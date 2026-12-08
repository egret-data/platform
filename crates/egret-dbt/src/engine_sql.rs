//! Runs the one statement egret itself sends to the engine for CI: dropping a CI schema.
//!
//! The statement runs as the CI environment's run-as service account (the account the build used,
//! so the account that owns what is dropped), never as a person. Only a schema egret names
//! (`ci_<project8>_<n>`) and a plain catalog identifier can be dropped.

use std::time::{Duration, Instant};

use serde_json::Value;
use uuid::Uuid;

use crate::ci_guard::is_ci_schema_name;
use crate::engine::{DbtEngineTokens, EngineDirectory};
use std::sync::Arc;

#[async_trait::async_trait]
pub trait EngineSql: Send + Sync {
    /// `DROP SCHEMA IF EXISTS "<catalog>"."<schema>" CASCADE` on the project's engine.
    async fn drop_schema(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
    ) -> Result<(), String>;
}

/// Trino over its HTTP protocol (`/v1/statement`, then `nextUri` until the statement ends).
pub struct TrinoEngineSql {
    engines: EngineDirectory,
    tokens: Arc<dyn DbtEngineTokens>,
    limit: Duration,
}

impl TrinoEngineSql {
    pub fn new(engines: EngineDirectory, tokens: Arc<dyn DbtEngineTokens>) -> Self {
        Self {
            engines,
            tokens,
            limit: Duration::from_secs(120),
        }
    }
}

fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[async_trait::async_trait]
impl EngineSql for TrinoEngineSql {
    async fn drop_schema(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        run_as: &str,
    ) -> Result<(), String> {
        if !is_ci_schema_name(schema) || !plain(catalog) {
            return Err("refusing to drop a schema egret did not name".into());
        }
        let ident = self
            .tokens
            .mint_service(run_as, self.limit.as_secs())
            .await
            .map_err(|_| "the run-as principal cannot be used".to_string())?;
        let p = self
            .engines
            .profile(workspace, database, catalog, schema, &ident)
            .await
            .map_err(|_| "the engine was not found".to_string())?;
        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let base = format!(
            "{}://{}:{}",
            s("http_scheme"),
            s("host"),
            p.get("port").and_then(Value::as_i64).unwrap_or(0)
        );
        let mut cb = reqwest::Client::builder().timeout(Duration::from_secs(30));
        if p.get("verify").and_then(Value::as_bool) == Some(false) {
            cb = cb.danger_accept_invalid_certs(true);
        }
        if let Some(pem) = p.get("tls_cert").and_then(Value::as_str) {
            if let Ok(c) = reqwest::Certificate::from_pem(pem.as_bytes()) {
                cb = cb.add_root_certificate(c);
            }
        }
        let http = cb.build().map_err(|e| e.to_string())?;
        let sql = format!("DROP SCHEMA IF EXISTS \"{catalog}\".\"{schema}\" CASCADE");
        let deadline = Instant::now() + self.limit;
        let mut resp: Value = http
            .post(format!("{base}/v1/statement"))
            .header("X-Trino-User", &ident.username)
            .header("X-Trino-Catalog", catalog)
            .bearer_auth(&ident.token)
            .body(sql)
            .send()
            .await
            .map_err(|e| format!("engine unreachable: {e}"))?
            .error_for_status()
            .map_err(|e| {
                format!(
                    "engine refused the statement: {}",
                    e.status().map(|s| s.as_u16()).unwrap_or(0)
                )
            })?
            .json()
            .await
            .map_err(|_| "the engine answered with something that is not JSON".to_string())?;
        loop {
            if let Some(e) = resp.get("error") {
                let m = e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the statement failed");
                return Err(m.lines().next().unwrap_or("").chars().take(300).collect());
            }
            let Some(next) = resp.get("nextUri").and_then(Value::as_str) else {
                return Ok(());
            };
            if Instant::now() > deadline {
                return Err("the engine did not finish the statement in time".into());
            }
            resp = http
                .get(next)
                .header("X-Trino-User", &ident.username)
                .bearer_auth(&ident.token)
                .send()
                .await
                .map_err(|e| format!("engine unreachable: {e}"))?
                .json()
                .await
                .map_err(|_| "the engine answered with something that is not JSON".to_string())?;
        }
    }
}
