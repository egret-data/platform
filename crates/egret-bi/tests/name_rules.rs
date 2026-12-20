//! B14 (KI-390, KI-393): blank/whitespace-only names, empty saved-query SQL,
//! and maximum name lengths are refused with stable 422 codes on every create
//! and update route; valid names still go through.
//!
//! DB-gated: self-skips without DATABASE_URL ONLY under `EGRET_ALLOW_DB_SKIP`, otherwise FAILS.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, dashboard_router, dataset_router, folder_router, sqllab_router, BiState,
    ChartRepo, DashboardRepo, DatasetRepo, NewColumn, SavedQueryRepo, SchemaService, SourceSpec,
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
    db_id: Uuid,
    ds: Uuid,
    chart: Uuid,
    dashboard: Uuid,
    saved: Uuid,
    folder: Uuid,
    tok: String,
}

async fn seed_user(db: &Db, ws: Uuid, role: &str) -> Uuid {
    let id: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("name_{}@egret.local", Uuid::new_v4().simple()))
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
        .bind(format!(
            "namecreator_{}@egret.local",
            Uuid::new_v4().simple()
        ))
        .fetch_one(&db.pool)
        .await
        .expect("creator");
        let slug = format!("name-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Name Rules Test', $2, 'active') RETURNING id",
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

        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let st = build_state(db.clone(), pdp);

        let spec = json!({
            "metrics": [], "dimensions": [], "columns": ["c"],
            "filters": [], "orderby": [], "row_limit": 10, "rollup_groups": []
        });
        let params = json!({ "version": 2, "spec": spec, "settings": {} });
        let source = SourceSpec::Virtual {
            sql: "SELECT 1 AS c".into(),
        };
        let cols = [NewColumn {
            column_name: "c".into(),
            data_type: "integer".into(),
            type_generic: "numeric".into(),
            is_temporal: false,
        }];
        let ds = st
            .datasets
            .create(
                ws,
                db_id,
                "Existing dataset",
                "",
                &source,
                &cols,
                Some(egret_core::UserId(owner)),
            )
            .await
            .expect("dataset")
            .id;
        let chart = st
            .charts
            .create(ws, ds, "Existing chart", "", "table", &params, Some(owner))
            .await
            .expect("chart")
            .id;
        let dashboard = st
            .dashboards
            .create(ws, "Existing dashboard", "", Some(owner))
            .await
            .expect("dashboard")
            .id;
        let saved = st
            .saved
            .create(
                ws,
                None,
                "Existing query",
                "SELECT 1",
                "",
                Some(egret_core::UserId(owner)),
            )
            .await
            .expect("saved query")
            .id;
        let folder = st
            .folders
            .create(ws, "dashboard", "Existing folder", Some(owner))
            .await
            .expect("folder")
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
            .merge(dashboard_router())
            .merge(sqllab_router())
            .merge(folder_router())
            .with_state(st);

        Some(Fx {
            app,
            db,
            slug,
            db_id,
            ds,
            chart,
            dashboard,
            saved,
            folder,
            tok,
        })
    }

    async fn req(
        &self,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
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
        let json = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes) }));
        (status, json)
    }

    async fn expect_code(&self, method: &str, uri: &str, body: serde_json::Value, code: &str) {
        let (status, json) = self.req(method, uri, Some(body)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{method} {uri}: {json}"
        );
        assert_eq!(json["code"], code, "{method} {uri}: {json}");
    }
}

fn chart_params() -> serde_json::Value {
    json!({
        "version": 2,
        "spec": {
            "metrics": [], "dimensions": [], "columns": ["c"],
            "filters": [], "orderby": [], "row_limit": 10, "rollup_groups": []
        },
        "settings": {}
    })
}

const BLANKS: [&str; 3] = ["", "   ", "\t\n "];

#[tokio::test]
async fn blank_dataset_names_are_refused_on_create_update_and_duplicate() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    for blank in BLANKS {
        fx.expect_code(
            "POST",
            &format!("/ws/{}/datasets", fx.slug),
            json!({
                "name": blank,
                "database_id": fx.db_id,
                "source": {"kind": "virtual", "sql": "SELECT 1"}
            }),
            "dataset_name_blank",
        )
        .await;
        fx.expect_code(
            "PUT",
            &format!("/ws/{}/datasets/{}", fx.slug, fx.ds),
            json!({"name": blank, "description": ""}),
            "dataset_name_blank",
        )
        .await;
        fx.expect_code(
            "POST",
            &format!("/ws/{}/datasets/{}/duplicate", fx.slug, fx.ds),
            json!({"name": blank}),
            "dataset_name_blank",
        )
        .await;
    }
}

#[tokio::test]
async fn blank_chart_names_are_refused_on_create_and_update() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    for blank in BLANKS {
        fx.expect_code(
            "POST",
            &format!("/ws/{}/charts", fx.slug),
            json!({
                "dataset_id": fx.ds, "name": blank, "description": "",
                "viz_type": "table", "params": chart_params()
            }),
            "chart_name_blank",
        )
        .await;
        fx.expect_code(
            "PUT",
            &format!("/ws/{}/charts/{}", fx.slug, fx.chart),
            json!({
                "dataset_id": fx.ds, "name": blank, "description": "",
                "viz_type": "table", "params": chart_params()
            }),
            "chart_name_blank",
        )
        .await;
    }
}

#[tokio::test]
async fn blank_dashboard_names_are_refused_on_create_and_update() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    for blank in BLANKS {
        fx.expect_code(
            "POST",
            &format!("/ws/{}/dashboards", fx.slug),
            json!({"name": blank, "description": ""}),
            "dashboard_name_blank",
        )
        .await;
        fx.expect_code(
            "PUT",
            &format!("/ws/{}/dashboards/{}", fx.slug, fx.dashboard),
            json!({
                "name": blank, "description": "", "parameters": [],
                "width": "fixed", "tabs": [], "cards": []
            }),
            "dashboard_name_blank",
        )
        .await;
    }
}

#[tokio::test]
async fn blank_saved_query_names_and_empty_sql_are_refused() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    for blank in BLANKS {
        fx.expect_code(
            "POST",
            &format!("/ws/{}/sqllab/queries", fx.slug),
            json!({"name": blank, "sql": "SELECT 1"}),
            "saved_query_name_blank",
        )
        .await;
        fx.expect_code(
            "PUT",
            &format!("/ws/{}/sqllab/queries/{}", fx.slug, fx.saved),
            json!({"name": blank, "sql": "SELECT 1"}),
            "saved_query_name_blank",
        )
        .await;
    }
    for empty in BLANKS {
        fx.expect_code(
            "POST",
            &format!("/ws/{}/sqllab/queries", fx.slug),
            json!({"name": "Valid name", "sql": empty}),
            "saved_query_sql_empty",
        )
        .await;
        fx.expect_code(
            "PUT",
            &format!("/ws/{}/sqllab/queries/{}", fx.slug, fx.saved),
            json!({"name": "Valid name", "sql": empty}),
            "saved_query_sql_empty",
        )
        .await;
    }
}

#[tokio::test]
async fn names_over_255_characters_are_refused_on_every_entity() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let too_long = "y".repeat(256);
    fx.expect_code(
        "POST",
        &format!("/ws/{}/datasets", fx.slug),
        json!({
            "name": too_long, "database_id": fx.db_id,
            "source": {"kind": "virtual", "sql": "SELECT 1"}
        }),
        "dataset_name_too_long",
    )
    .await;
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/datasets/{}", fx.slug, fx.ds),
        json!({"name": too_long, "description": ""}),
        "dataset_name_too_long",
    )
    .await;
    fx.expect_code(
        "POST",
        &format!("/ws/{}/charts", fx.slug),
        json!({
            "dataset_id": fx.ds, "name": too_long, "description": "",
            "viz_type": "table", "params": chart_params()
        }),
        "chart_name_too_long",
    )
    .await;
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/charts/{}", fx.slug, fx.chart),
        json!({
            "dataset_id": fx.ds, "name": too_long, "description": "",
            "viz_type": "table", "params": chart_params()
        }),
        "chart_name_too_long",
    )
    .await;
    fx.expect_code(
        "POST",
        &format!("/ws/{}/dashboards", fx.slug),
        json!({"name": too_long, "description": ""}),
        "dashboard_name_too_long",
    )
    .await;
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/dashboards/{}", fx.slug, fx.dashboard),
        json!({
            "name": too_long, "description": "", "parameters": [],
            "width": "fixed", "tabs": [], "cards": []
        }),
        "dashboard_name_too_long",
    )
    .await;
    fx.expect_code(
        "POST",
        &format!("/ws/{}/sqllab/queries", fx.slug),
        json!({"name": too_long, "sql": "SELECT 1"}),
        "saved_query_name_too_long",
    )
    .await;
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/sqllab/queries/{}", fx.slug, fx.saved),
        json!({"name": too_long, "sql": "SELECT 1"}),
        "saved_query_name_too_long",
    )
    .await;
    fx.expect_code(
        "POST",
        &format!("/ws/{}/folders/dashboards", fx.slug),
        json!({"name": too_long}),
        "folder_name_too_long",
    )
    .await;
    fx.expect_code(
        "PATCH",
        &format!("/ws/{}/folders/dashboards/{}", fx.slug, fx.folder),
        json!({"name": too_long}),
        "folder_name_too_long",
    )
    .await;
}

#[tokio::test]
async fn valid_names_are_trimmed_and_accepted() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let max_name = "z".repeat(255);
    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/dashboards", fx.slug),
            Some(json!({"name": "  Sales overview  ", "description": ""})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Sales overview", "{body}");

    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/dashboards", fx.slug),
            Some(json!({"name": max_name, "description": ""})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], max_name, "{body}");

    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/sqllab/queries", fx.slug),
            Some(json!({"name": "  Monthly revenue  ", "sql": "SELECT 1"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Monthly revenue", "{body}");

    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts", fx.slug),
            Some(json!({
                "dataset_id": fx.ds, "name": "  Revenue chart  ", "description": "",
                "viz_type": "table", "params": chart_params()
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "Revenue chart", "{body}");

    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/folders/dashboards", fx.slug),
            Some(json!({"name": max_name})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], max_name, "{body}");
}

#[tokio::test]
async fn duplicating_a_chart_validates_the_generated_copy_name() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let max_name = "c".repeat(255);
    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts", fx.slug),
            Some(json!({
                "dataset_id": fx.ds, "name": max_name, "description": "",
                "viz_type": "table", "params": chart_params()
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let chart_id = body["id"].as_str().expect("chart id").to_string();
    // "<255 chars> (copy)" exceeds the limit, so the copy is refused.
    let (status, body) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/{}/duplicate", fx.slug, chart_id),
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "duplicate must apply the name rules: {body}"
    );
    assert_eq!(body["code"], "chart_name_too_long", "{body}");
}

#[tokio::test]
async fn edits_that_keep_a_legacy_name_are_accepted() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let long = "L".repeat(280);
    let decomposed = "Cafe\u{301} legacy";
    let legacies = [long.as_str(), decomposed];

    for legacy in legacies {
        sqlx::query("UPDATE analytics.datasets SET name=$1 WHERE id=$2")
            .bind(legacy)
            .bind(fx.ds)
            .execute(&fx.db.pool)
            .await
            .unwrap();
        let (status, body) = fx
            .req(
                "PUT",
                &format!("/ws/{}/datasets/{}", fx.slug, fx.ds),
                Some(json!({"name": legacy, "description": "edited"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{legacy}: {body}");
        assert_eq!(body["name"], legacy, "{body}");
        assert_eq!(body["description"], "edited", "{body}");
    }
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/datasets/{}", fx.slug, fx.ds),
        json!({"name": long, "description": ""}),
        "dataset_name_too_long",
    )
    .await;

    for legacy in legacies {
        sqlx::query("UPDATE analytics.charts SET name=$1 WHERE id=$2")
            .bind(legacy)
            .bind(fx.chart)
            .execute(&fx.db.pool)
            .await
            .unwrap();
        let (status, body) = fx
            .req(
                "PUT",
                &format!("/ws/{}/charts/{}", fx.slug, fx.chart),
                Some(json!({
                    "dataset_id": fx.ds, "name": legacy, "description": "edited",
                    "viz_type": "table", "params": chart_params()
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{legacy}: {body}");
        assert_eq!(body["name"], legacy, "{body}");
        assert_eq!(body["description"], "edited", "{body}");
    }
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/charts/{}", fx.slug, fx.chart),
        json!({
            "dataset_id": fx.ds, "name": long, "description": "",
            "viz_type": "table", "params": chart_params()
        }),
        "chart_name_too_long",
    )
    .await;

    for legacy in legacies {
        sqlx::query("UPDATE analytics.dashboards SET name=$1 WHERE id=$2")
            .bind(legacy)
            .bind(fx.dashboard)
            .execute(&fx.db.pool)
            .await
            .unwrap();
        let (status, body) = fx
            .req(
                "PUT",
                &format!("/ws/{}/dashboards/{}", fx.slug, fx.dashboard),
                Some(json!({"name": legacy, "description": "edited"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{legacy}: {body}");
        assert_eq!(body["name"], legacy, "{body}");
        assert_eq!(body["description"], "edited", "{body}");
    }
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/dashboards/{}", fx.slug, fx.dashboard),
        json!({"name": long, "description": ""}),
        "dashboard_name_too_long",
    )
    .await;

    for legacy in legacies {
        sqlx::query("UPDATE analytics.saved_queries SET name=$1 WHERE id=$2")
            .bind(legacy)
            .bind(fx.saved)
            .execute(&fx.db.pool)
            .await
            .unwrap();
        let (status, body) = fx
            .req(
                "PUT",
                &format!("/ws/{}/sqllab/queries/{}", fx.slug, fx.saved),
                Some(json!({"name": legacy, "sql": "SELECT 1", "description": "edited"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{legacy}: {body}");
        assert_eq!(body["name"], legacy, "{body}");
        assert_eq!(body["description"], "edited", "{body}");
    }
    fx.expect_code(
        "PUT",
        &format!("/ws/{}/sqllab/queries/{}", fx.slug, fx.saved),
        json!({"name": long, "sql": "SELECT 1"}),
        "saved_query_name_too_long",
    )
    .await;

    for legacy in legacies {
        sqlx::query("UPDATE analytics.folders SET name=$1 WHERE id=$2")
            .bind(legacy)
            .bind(fx.folder)
            .execute(&fx.db.pool)
            .await
            .unwrap();
        let (status, body) = fx
            .req(
                "PATCH",
                &format!("/ws/{}/folders/dashboards/{}", fx.slug, fx.folder),
                Some(json!({"name": legacy})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{legacy}: {body}");
        assert_eq!(body["name"], legacy, "{body}");
    }
    fx.expect_code(
        "PATCH",
        &format!("/ws/{}/folders/dashboards/{}", fx.slug, fx.folder),
        json!({"name": long}),
        "folder_name_too_long",
    )
    .await;
}
