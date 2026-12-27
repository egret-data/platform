//! For the ignored live tests: one statement over HTTP, and the production query port, both on
//! the Trino at `EGRET_TEST_TRINO_HOST` and `EGRET_TEST_TRINO_PORT`.
#![allow(dead_code)]

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use egret_query::execution::model::Limits;
use egret_query::{DatabaseRepo, EngineState, JobManager, QueryStore};
use egret_storage::ObjectStore;
use serde_json::Value;
use uuid::Uuid;

pub fn trino_at() -> (String, u16) {
    let host = std::env::var("EGRET_TEST_TRINO_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("EGRET_TEST_TRINO_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);
    (host, port)
}

/// Run one statement on Trino over HTTP (curl, as the other live tests do); the data rows.
pub fn trino(sql: &str) -> Vec<Value> {
    let (host, port) = trino_at();
    let mut next = format!("http://{host}:{port}/v1/statement");
    let mut first = true;
    let mut rows = Vec::new();
    loop {
        let mut cmd = Command::new("curl");
        cmd.args(["-sS", "-m", "900", "-H", "X-Trino-User: egret"]);
        if first {
            cmd.args(["--data-binary", sql]);
        }
        cmd.arg(&next);
        let out = cmd.output().expect("curl");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).expect("trino json");
        if let Some(e) = v.get("error") {
            panic!("trino: {}", e["message"]);
        }
        if let Some(d) = v["data"].as_array() {
            rows.extend(d.iter().cloned());
        }
        match v["nextUri"].as_str() {
            Some(u) => {
                next = u.to_string();
                first = false;
            }
            None => return rows,
        }
    }
}

// ── the production engine port over the demo Trino ──────────────────────────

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

pub fn engine(db: &egret_metastore::Db) -> EngineState {
    let store = QueryStore::new(db.clone());
    let databases = DatabaseRepo::new(
        db.clone(),
        egret_secrets::SecretStore::new(db.clone(), None),
        egret_secrets::WorkspaceSecretStore::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
        ),
    );
    let storage: Arc<dyn ObjectStore> = Arc::new(egret_storage::MemStore::default());
    let limits = Limits {
        max_rows: 1_000,
        timeout: Duration::from_secs(600),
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
    EngineState {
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
        users: egret_auth::users::UserRepo::new(db.clone()),
        engine_minter: Arc::new(NoMinter),
    }
}
