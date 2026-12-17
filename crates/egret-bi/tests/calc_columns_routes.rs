//! KI-104 / KI-106: calculated-column references, formula errors and dataset preview.
//! DB-gated: self-skips without DATABASE_URL only under `EGRET_ALLOW_DB_SKIP`, otherwise FAILS.
//!
//! The formula-error tests stop before any engine probe (strict reference validation), so they
//! need no live Trino; the chart-data tests only compile SQL. Preview row content is covered by
//! `chartquery::tests::build_preview_includes_all_calculated_columns` and the engine-gated test
//! in `chart_engine.rs`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, dataset_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, SavedQueryRepo,
    SchemaService,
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
    owner: Uuid,
    ds: Uuid,
    tok: String,
}

async fn seed_user(db: &Db, ws: Uuid, role: &str) -> Uuid {
    let id: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("calc_{}@egret.local", Uuid::new_v4().simple()))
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

async fn seed_dataset(db: &Db, ws: Uuid, db_id: Uuid, owner: Uuid, tag: &str) -> Uuid {
    let ds: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.datasets (workspace_id, database_id, name, description, catalog, schema_name, table_name, created_by) \
         VALUES ($1,$2,$3,'', 'tpch', 'tiny', 'orders', $4) RETURNING id",
    )
    .bind(ws)
    .bind(db_id)
    .bind(format!("orders-{tag}-{}", Uuid::new_v4().simple()))
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert dataset");
    for (i, (name, ty, tg, temporal)) in [
        ("region", "varchar", "string", false),
        ("price", "double", "numeric", false),
        ("orderdate", "date", "temporal", true),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO analytics.dataset_columns (dataset_id, column_name, data_type, type_generic, is_temporal, ordinal) \
             VALUES ($1,$2,$3,$4,$5,$6)",
        )
        .bind(ds)
        .bind(name)
        .bind(ty)
        .bind(tg)
        .bind(temporal)
        .bind(i as i32)
        .execute(&db.pool)
        .await
        .expect("seed column");
    }
    ds
}

async fn add_calc(fx: &Fx, ds: Uuid, name: &str, expr: &str) {
    sqlx::query(
        "INSERT INTO analytics.dataset_columns \
           (dataset_id, column_name, data_type, type_generic, is_temporal, ordinal, expression, verbose_name, description) \
         VALUES ($1,$2,'double','numeric',false, \
           (SELECT COALESCE(MAX(ordinal),-1)+1 FROM analytics.dataset_columns WHERE dataset_id=$1), $3,'','')",
    )
    .bind(ds)
    .bind(name)
    .bind(expr)
    .execute(&fx.db.pool)
    .await
    .expect("add calc column");
}

async fn add_metric(fx: &Fx, ds: Uuid, name: &str, expr: &str) {
    sqlx::query(
        "INSERT INTO analytics.dataset_metrics \
           (dataset_id, metric_name, expression, data_type, type_generic, verbose_name, description, format, ordinal) \
         VALUES ($1,$2,$3,'double','numeric','','','',0)",
    )
    .bind(ds)
    .bind(name)
    .bind(expr)
    .execute(&fx.db.pool)
    .await
    .expect("add metric");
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
        .expect("user");
        let slug = format!("calc-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Calc Test', $2, 'active') RETURNING id",
        )
        .bind(&slug)
        .bind(creator)
        .fetch_one(&db.pool)
        .await
        .expect("workspace");
        let owner = seed_user(&db, ws, "ws_editor").await;
        let db_id: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (workspace_id, name, engine, host, port, options) \
             VALUES ($1, $2, 'trino', 'localhost', 8080, '{}'::jsonb) RETURNING id",
        )
        .bind(ws)
        .bind(format!("db-{}", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("database");
        let ds = seed_dataset(&db, ws, db_id, owner, "main").await;

        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let st = build_state(db.clone(), pdp);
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
            owner,
            ds,
            tok,
        })
    }

    async fn req(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(path)
            .header("Cookie", format!("egret_session={}", self.tok));
        if body.is_some() {
            b = b.header("Content-Type", "application/json");
        }
        let res = self
            .app
            .clone()
            .oneshot(
                b.body(
                    body.map(|v| Body::from(v.to_string()))
                        .unwrap_or(Body::empty()),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn ds_path(&self) -> String {
        format!("/ws/{}/datasets/{}", self.slug, self.ds)
    }
}

#[tokio::test]
async fn a_calc_column_cycle_is_refused_with_a_clear_422() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    add_calc(&fx, fx.ds, "a", "b + 1").await;
    add_calc(&fx, fx.ds, "b", "a + 1").await;

    let (status, body) = fx
        .req(
            "POST",
            &format!("{}/columns", fx.ds_path()),
            Some(json!({"column_name": "c", "expression": "a + 1"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_cycle", "{body}");
    let err = body["error"].as_str().unwrap_or("");
    assert!(
        err.contains("a") && err.contains("b") && err.contains("→"),
        "clear cycle sentence naming the columns: {err}"
    );
}

#[tokio::test]
async fn a_self_referencing_calc_column_is_refused() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body) = fx
        .req(
            "POST",
            &format!("{}/columns", fx.ds_path()),
            Some(json!({"column_name": "selfie", "expression": "selfie + 1"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_cycle", "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("selfie → selfie"),
        "{body}"
    );
}

#[tokio::test]
async fn an_unknown_column_in_a_formula_is_a_422_sentence_not_a_502() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body) = fx
        .req(
            "POST",
            &format!("{}/columns", fx.ds_path()),
            Some(json!({"column_name": "bad", "expression": "no_such_col + 1"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_invalid", "{body}");
    let err = body["error"].as_str().unwrap_or("");
    assert!(
        err.contains("no_such_col"),
        "sentence names the column: {err}"
    );
    assert!(!err.contains("engine:"), "never raw engine text: {err}");

    // Updating an existing calc column goes through the same validation.
    add_calc(&fx, fx.ds, "existing", "price * 2").await;
    let (status, body) = fx
        .req(
            "PUT",
            &format!("{}/columns/existing", fx.ds_path()),
            Some(json!({"expression": "missing_col * 3"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_invalid", "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("missing_col"),
        "{body}"
    );
}

#[tokio::test]
async fn another_datasets_calc_column_cannot_be_referenced() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db_id: Uuid =
        sqlx::query_scalar("SELECT database_id FROM analytics.datasets WHERE id = $1")
            .bind(fx.ds)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    // Same workspace, different dataset.
    let other = seed_dataset(&fx.db, fx.ws, db_id, fx.owner, "other").await;
    add_calc(&fx, other, "other_calc", "price * 9").await;
    // Different workspace + database.
    let other_ws = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Other', $2, 'active') RETURNING id",
    )
    .bind(format!("calc-other-{}", Uuid::new_v4().simple()))
    .bind(fx.owner)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let other_db = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port, options) \
         VALUES ($1, $2, 'trino', 'localhost', 8080, '{}'::jsonb) RETURNING id",
    )
    .bind(other_ws)
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let foreign = seed_dataset(&fx.db, other_ws, other_db, fx.owner, "foreign").await;
    add_calc(&fx, foreign, "foreign_calc", "price * 7").await;

    for needle in ["other_calc", "foreign_calc"] {
        let (status, body) = fx
            .req(
                "POST",
                &format!("{}/columns", fx.ds_path()),
                Some(json!({"column_name": format!("bad_{needle}"), "expression": format!("{needle} + 1")})),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{needle}: {body}");
        assert_eq!(
            body["code"], "calculated_column_invalid",
            "{needle}: {body}"
        );
        assert!(
            body["error"].as_str().unwrap_or("").contains(needle),
            "names the out-of-scope column: {body}"
        );
    }
}

#[tokio::test]
async fn a_reference_to_a_missing_or_deleted_calc_column_is_refused() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    // `uses_gone` was saved against a calculated column that no longer exists (deleted).
    add_calc(&fx, fx.ds, "uses_gone", "gone + 1").await;
    let (status, body) = fx
        .req(
            "POST",
            &format!("{}/columns", fx.ds_path()),
            Some(json!({"column_name": "downstream", "expression": "uses_gone + 1"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_invalid", "{body}");
    let err = body["error"].as_str().unwrap_or("");
    assert!(err.contains("uses_gone") && err.contains("gone"), "{err}");
}

#[tokio::test]
async fn metric_validation_expands_calc_columns_and_refuses_cycles() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    add_calc(&fx, fx.ds, "a", "b + 1").await;
    add_calc(&fx, fx.ds, "b", "a + 1").await;
    let (status, body) = fx
        .req(
            "POST",
            &format!("{}/metrics", fx.ds_path()),
            Some(json!({"metric_name": "loopy", "expression": "SUM(a)"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_cycle", "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("a → b → a"),
        "{body}"
    );

    let (status, body) = fx
        .req(
            "POST",
            &format!("{}/metrics", fx.ds_path()),
            Some(json!({"metric_name": "bad", "expression": "SUM(no_such_col)"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_invalid", "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("no_such_col"),
        "{body}"
    );
}

#[tokio::test]
async fn chart_data_route_expands_calc_columns_and_refuses_cycles() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    add_calc(&fx, fx.ds, "double_price", "price * 2").await;
    add_calc(&fx, fx.ds, "plus_one", "double_price + 1").await;
    add_metric(&fx, fx.ds, "rev", "SUM(plus_one)").await;

    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/data", fx.slug),
            Some(json!({
                "dataset_id": fx.ds,
                "query_spec": {
                    "metrics": ["rev"],
                    "dimensions": ["region", "plus_one"],
                    "columns": [],
                    "filters": [{"col": "plus_one", "op": "gt", "value": 5}],
                    "orderby": [{"field": "rev", "desc": true}],
                    "row_limit": 100,
                    "rollup_groups": []
                }
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sql = body["sql"].as_str().expect("compiled sql");
    let plus_one = "(\n(\nprice * 2\n) + 1\n)";
    assert!(
        sql.contains(&format!("{plus_one} AS \"plus_one\"")),
        "{sql}"
    );
    assert!(
        sql.contains(&format!("GROUP BY \"region\", {plus_one}")),
        "{sql}"
    );
    assert!(sql.contains("SUM((\n(\nprice * 2\n) + 1\n))"), "{sql}");
    assert!(sql.contains(&format!("WHERE {plus_one} > 5")), "{sql}");
    assert!(sql.contains("ORDER BY \"rev\" DESC"), "{sql}");

    // A cycle stored in the snapshot is refused during SQL compilation, not left to the engine.
    add_calc(&fx, fx.ds, "loop_a", "loop_b + 1").await;
    add_calc(&fx, fx.ds, "loop_b", "loop_a + 1").await;
    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/data", fx.slug),
            Some(json!({
                "dataset_id": fx.ds,
                "query_spec": {
                    "metrics": [],
                    "dimensions": [],
                    "columns": ["loop_a"],
                    "filters": [],
                    "orderby": [],
                    "row_limit": 10,
                    "rollup_groups": []
                }
            })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_cycle", "{body}");
}

#[tokio::test]
async fn finding_4_chart_data_passes_a_metric_referencing_a_missing_column_through() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    // Saved earlier (strict save validation only), while the source snapshot no longer has
    // `newcol`: the snapshot has no calculated column matching it, so runtime expansion must
    // pass it through unchanged instead of refusing with a 422.
    add_metric(&fx, fx.ds, "missing_col_sum", "SUM(newcol)").await;
    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/data", fx.slug),
            Some(json!({
                "dataset_id": fx.ds,
                "query_spec": {
                    "metrics": ["missing_col_sum"],
                    "dimensions": ["region"],
                    "columns": [],
                    "filters": [],
                    "orderby": [],
                    "row_limit": 10,
                    "rollup_groups": []
                }
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sql = body["sql"].as_str().expect("compiled sql");
    assert!(sql.contains("SUM(newcol)"), "{sql}");
    assert!(sql.contains("AS \"missing_col_sum\""), "{sql}");
}

#[tokio::test]
async fn runtime_engine_rejection_is_the_coded_422_sentence_on_chart_run() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    // A Trino coordinator stub that rejects the statement the way the real
    // engine rejects a saved formula whose source column is gone. The request
    // itself is valid (auth + spec compile), so only the runtime path can turn
    // this engine rejection into the coded 422 sentence.
    let stub = axum::Router::new().route(
        "/v1/statement",
        axum::routing::post(|| async {
            axum::Json(serde_json::json!({
                "error": {
                    "message": "line 1:15: Column 'newcol' cannot be resolved"
                }
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port() as i32;
    let server = tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
    sqlx::query(
        "UPDATE query.databases SET host = '127.0.0.1', port = $1 \
         WHERE id = (SELECT database_id FROM analytics.datasets WHERE id = $2)",
    )
    .bind(port)
    .bind(fx.ds)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    add_metric(&fx, fx.ds, "missing_col_sum", "SUM(newcol)").await;
    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/run", fx.slug),
            Some(json!({
                "dataset_id": fx.ds,
                "query_spec": {
                    "metrics": ["missing_col_sum"],
                    "dimensions": ["region"],
                    "columns": [],
                    "filters": [],
                    "orderby": [],
                    "row_limit": 10,
                    "rollup_groups": []
                }
            })),
        )
        .await;
    server.abort();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "calculated_column_invalid", "{body}");
    assert_eq!(body["column"], "newcol", "{body}");
    let err = body["error"].as_str().unwrap_or("");
    assert!(
        err.contains("calculated column \"newcol\" is invalid"),
        "{err}"
    );
    assert!(err.contains("the engine rejected the formula"), "{err}");
    assert!(err.contains("Column 'newcol' cannot be resolved"), "{err}");
    assert!(!err.contains("check the formula"), "{err}");
    assert!(!err.contains("engine:"), "never raw engine text: {err}");
}
