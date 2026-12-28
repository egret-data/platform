//! `schema_log_as_service` through the real `EngineState`, against a fake coordinator: the
//! log's one entry counts as two when the newest snapshot's columns are not the table's, and
//! the whole call keeps to the time it was given.
//!
//! DB-gated (`DATABASE_URL`); no live engine needed.

use std::time::{Duration, Instant};

use std::sync::Arc;

use async_trait::async_trait;
use axum::{routing::post, Json, Router};
use egret_query::execution::model::Limits;
use egret_query::DatabaseRepo;
use egret_query::{EngineState, JobManager, QueryStore};
use egret_query_api::QueryExecPort;
use egret_storage::{ObjectStore, StorageError};
use serde_json::json;
use uuid::Uuid;

#[derive(Default)]
struct MemStore;

#[async_trait]
impl ObjectStore for MemStore {
    async fn put(&self, _uri: &str, _bytes: Vec<u8>) -> Result<(), StorageError> {
        Ok(())
    }
    async fn get(&self, uri: &str) -> Result<Vec<u8>, StorageError> {
        Err(StorageError::NotFound(uri.into()))
    }
    async fn delete(&self, _uri: &str) -> Result<(), StorageError> {
        Ok(())
    }
    async fn copy(&self, src: &str, _dst: &str) -> Result<(), StorageError> {
        Err(StorageError::NotFound(src.into()))
    }
    async fn list(
        &self,
        _prefix: &str,
        _delimiter: Option<&str>,
    ) -> Result<egret_storage::Listing, StorageError> {
        Ok(egret_storage::Listing {
            folders: Vec::new(),
            objects: Vec::new(),
        })
    }
}

struct AllowAllPdp;
#[async_trait]
impl egret_core::authz::Pdp for AllowAllPdp {
    async fn authorize(
        &self,
        _s: &egret_core::authz::Subject,
        _a: &str,
        _r: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        Ok(egret_core::authz::Decision {
            allow: true,
            reasons: vec![],
        })
    }
}

/// The connection is not delegated: no engine token is ever asked for.
struct NoMinter;
#[async_trait]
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

struct UnusedFactory;
#[async_trait]
impl egret_query::execution::connector::ConnectorFactory for UnusedFactory {
    async fn build(
        &self,
        _db: &egret_query::Database,
        _secret: Option<String>,
        _session_user: Option<String>,
        _bearer_token: Option<String>,
    ) -> Result<Box<dyn egret_query::execution::connector::Connector>, egret_query::EngineError>
    {
        Err(egret_query::EngineError::Connect("unused (test)".into()))
    }
}

struct Fixture {
    st: EngineState,
    ws: Uuid,
    database_id: Uuid,
    user: egret_core::UserId,
}

async fn fixture(port: u16) -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = egret_metastore::Db::connect(&url, 5)
        .await
        .expect("connect");
    db.migrate().await.expect("migrate");
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!(
                "schema-log-{}@egret.local",
                Uuid::new_v4().simple()
            ))
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Schema Log', $2, 'active') RETURNING id",
    )
    .bind(format!("schema-log-{}", Uuid::new_v4().simple()))
    .bind(uid)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    let database_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, options, workspace_id, delegated) \
         VALUES ($1, 'trino', '127.0.0.1', $2, $3, $4, false) RETURNING id",
    )
    .bind(format!("t-{}", Uuid::new_v4().simple()))
    .bind(i32::from(port))
    .bind(serde_json::json!({ "user": "egret", "http_scheme": "http" }))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("insert trino database");

    let store = QueryStore::new(db.clone());
    let databases = DatabaseRepo::new(
        db.clone(),
        egret_secrets::SecretStore::new(db.clone(), None),
        egret_secrets::WorkspaceSecretStore::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
    );
    let storage: Arc<dyn ObjectStore> = Arc::new(MemStore);
    let limits = Limits {
        max_rows: 1_000,
        timeout: std::time::Duration::from_secs(10),
    };
    let jobs = JobManager::new(
        store.clone(),
        databases.clone(),
        Arc::new(UnusedFactory),
        storage.clone(),
        "s3://warehouse".into(),
        "query-results".into(),
        limits.clone(),
        100,
    );
    let st = EngineState {
        store,
        jobs,
        databases,
        storage,
        bucket_uri: "s3://warehouse".into(),
        results_prefix: "query-results".into(),
        limits,
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp: Arc::new(AllowAllPdp),
        users: egret_auth::users::UserRepo::new(db),
        engine_minter: Arc::new(NoMinter),
    };
    Fixture {
        st,
        ws,
        database_id,
        user: egret_core::UserId(uid),
    }
}

/// A coordinator whose metadata log has one entry. The kept snapshot's columns are `then`, the
/// table's are `a, b`; each columns question takes `delay`.
async fn coordinator(then: &'static [&'static str], delay: Duration) -> u16 {
    let app = Router::new().route(
        "/v1/statement",
        post(move |sql: String| async move {
            let (columns, data) = if sql.contains("$metadata_log_entries") {
                (vec!["s", "c", "n"], json!([[1, 1, 1]]))
            } else {
                tokio::time::sleep(delay).await;
                let columns = if sql.contains("FOR VERSION AS OF") {
                    then.to_vec()
                } else {
                    vec!["a", "b"]
                };
                (columns, json!([]))
            };
            let columns: Vec<_> = columns
                .iter()
                .map(|name| json!({ "name": name, "type": "bigint" }))
                .collect();
            Json(json!({ "id": "q", "columns": columns, "data": data,
                         "stats": { "state": "FINISHED" } }))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    port
}

async fn entries(
    then: &'static [&'static str],
    delay: Duration,
    timeout: Duration,
) -> egret_core::Result<i64> {
    let f = fixture(coordinator(then, delay).await).await;
    let log =
        f.st.schema_log_as_service(f.ws, f.database_id, "iceberg", "sales", "orders", timeout)
            .await?;
    Ok(log[0].entries)
}

#[tokio::test]
async fn a_snapshot_with_other_columns_is_a_second_entry() {
    let ten = Duration::from_secs(10);
    let same = entries(&["a", "b"], Duration::ZERO, ten).await.unwrap();
    assert_eq!(same, 1);
    for then in [&["a", "c"][..], &["b", "a"], &["a"]] {
        let n = entries(then, Duration::ZERO, ten).await.unwrap();
        assert_eq!(n, 2, "{then:?}");
    }
}

#[tokio::test]
async fn the_columns_questions_keep_to_the_time_the_log_was_given() {
    let started = Instant::now();
    let asked = entries(&["a", "b"], Duration::from_secs(20), Duration::from_secs(2)).await;
    assert!(asked.is_err(), "{asked:?}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}
