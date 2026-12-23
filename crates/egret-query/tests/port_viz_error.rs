//! L1 (QA M9): the production `QueryExecPort::execute_viz_as` types a Trino resource refusal
//! as `ExecFailureKind::ResourceExhausted`, through the real `EngineState` (workspace scope,
//! principal, connector, error table), against a fake coordinator at the HTTP level. The
//! other verbs keep answering the same refusal with the engine's words.
//!
//! DB-gated (`DATABASE_URL`); no live engine needed.

use std::sync::Arc;

use async_trait::async_trait;
use axum::{routing::post, Json, Router};
use egret_query::execution::model::Limits;
use egret_query::DatabaseRepo;
use egret_query::{EngineState, JobManager, QueryStore};
use egret_query_api::{ExecFailure, ExecFailureKind, QueryExecPort};
use egret_storage::{ObjectStore, StorageError};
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

/// A coordinator that refuses every statement with `errorName` = `code`, as Trino does when a
/// query passes its per-node memory limit.
async fn refusing_coordinator(code: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/v1/statement",
        post(move || async move {
            Json(serde_json::json!({
                "id": "20261223_000000_00000_fake0",
                "stats": { "state": "FAILED" },
                "error": {
                    "message": "Query exceeded per-node memory limit of 307.20MB \
                                [Top Consumers: {MarkDistinctOperator=229MB}]",
                    "errorName": code,
                    "errorType": "INSUFFICIENT_RESOURCES"
                }
            }))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (port, srv)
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
            .bind(format!("viz-err-{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Viz Error', $2, 'active') RETURNING id",
    )
    .bind(format!("viz-err-{}", Uuid::new_v4().simple()))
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

fn limits() -> Limits {
    Limits {
        max_rows: 1_000,
        timeout: std::time::Duration::from_secs(10),
    }
}

/// A Trino memory refusal on a viz run reaches the caller typed, with the engine's words only
/// in the logged detail. Pointing `execute_viz_as` back at `execute_error` fails here.
#[tokio::test]
async fn execute_viz_as_types_a_trino_memory_refusal() {
    let (port, srv) = refusing_coordinator("EXCEEDED_LOCAL_MEMORY_LIMIT").await;
    let f = fixture(port).await;
    let p: &dyn QueryExecPort = &f.st;
    let e = p
        .execute_viz_as(
            f.ws,
            f.database_id,
            f.user,
            "SELECT count(DISTINCT x) FROM t",
            &[],
            limits(),
        )
        .await
        .expect_err("the coordinator refuses every statement");
    srv.abort();
    assert_eq!(
        ExecFailure::kind_of(&e),
        Some(ExecFailureKind::ResourceExhausted),
        "{e:?}"
    );
    assert!(matches!(e, egret_core::Error::Internal(_)), "{e:?}");
}

/// The same refusal through the shared verb stays the author's `InvalidInput` with the
/// engine's words (SQL Lab, the Data API, workflows).
#[tokio::test]
async fn execute_as_with_params_keeps_the_engine_words_for_the_same_refusal() {
    let (port, srv) = refusing_coordinator("EXCEEDED_LOCAL_MEMORY_LIMIT").await;
    let f = fixture(port).await;
    let p: &dyn QueryExecPort = &f.st;
    let e = p
        .execute_as_with_params(
            f.ws,
            f.database_id,
            f.user,
            "SELECT count(DISTINCT x) FROM t",
            &[],
            limits(),
        )
        .await
        .expect_err("the coordinator refuses every statement");
    srv.abort();
    assert_eq!(ExecFailure::kind_of(&e), None, "{e:?}");
    assert!(
        matches!(e, egret_core::Error::InvalidInput(ref m) if m.contains("307.20MB")),
        "{e:?}"
    );
}

/// A statement error on a viz run is not a resource refusal: the viz verb answers it exactly as
/// the shared one does.
#[tokio::test]
async fn execute_viz_as_answers_a_statement_error_as_execute_does() {
    let (port, srv) = refusing_coordinator("TABLE_NOT_FOUND").await;
    let f = fixture(port).await;
    let p: &dyn QueryExecPort = &f.st;
    let e = p
        .execute_viz_as(f.ws, f.database_id, f.user, "SELECT 1", &[], limits())
        .await
        .expect_err("the coordinator refuses every statement");
    srv.abort();
    assert_eq!(ExecFailure::kind_of(&e), None, "{e:?}");
    assert!(matches!(e, egret_core::Error::InvalidInput(_)), "{e:?}");
}
