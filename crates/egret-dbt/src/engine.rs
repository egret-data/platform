//! The engine connection a dbt run uses: where the engine is (from the project's registered
//! database) and a short-lived token for the caller. The token is minted per invocation by an
//! injected [`DbtEngineTokens`] so this crate carries no signer; it travels in the request to
//! the session server's environment, never in a file, a log or an audit row.

use async_trait::async_trait;
use egret_core::{Error, Result};
use egret_metastore::Db;
use serde_json::{json, Value};
use uuid::Uuid;

/// A signed engine identity for one user.
pub struct EngineIdentity {
    /// The engine principal name (`preferred_username` of the token).
    pub username: String,
    pub token: String,
}

#[async_trait]
pub trait DbtEngineTokens: Send + Sync {
    /// Mint a token for `user` valid for `ttl_s` seconds.
    async fn mint(&self, user: Uuid, ttl_s: u64) -> std::result::Result<EngineIdentity, String>;

    /// Mint a token for an egret-created deployment service principal (`svc_dbt_<workspace>_<env>`),
    /// no groups, valid `ttl_s` seconds. Implementations refuse any name outside that prefix, so
    /// this can never sign for a person or for another machine principal. Not called before the
    /// runner lands (P3 BE#2).
    async fn mint_service(
        &self,
        name: &str,
        ttl_s: u64,
    ) -> std::result::Result<EngineIdentity, String>;
}

/// Prefix of every run-as principal egret creates for a deployment environment.
pub const SERVICE_PRINCIPAL_PREFIX: &str = "svc_dbt_";

/// Where a project's engine is, read from `query.databases`.
#[derive(Clone)]
pub struct EngineDirectory {
    db: Db,
}

impl EngineDirectory {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub(crate) fn pool(&self) -> &sqlx::PgPool {
        &self.db.pool
    }

    /// The `engine` object the session server expects. `workspace` scopes the lookup: a database
    /// of another workspace answers "not found".
    pub async fn profile(
        &self,
        workspace: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        id: &EngineIdentity,
    ) -> Result<Value> {
        let row: Option<(String, i32, Value)> = sqlx::query_as(
            "SELECT host, port, options FROM query.databases \
              WHERE id = $1 AND workspace_id = $2",
        )
        .bind(database)
        .bind(workspace)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
        let Some((host, port, options)) = row else {
            return Err(Error::NotFound("the project's engine was not found".into()));
        };
        let scheme = options
            .get("http_scheme")
            .and_then(Value::as_str)
            .unwrap_or("https");
        Ok(json!({
            "host": host,
            "port": port,
            "http_scheme": scheme,
            "user": id.username,
            "catalog": catalog,
            "schema": schema,
            "token": id.token,
            "verify": options.get("verify").and_then(Value::as_bool).unwrap_or(true),
            "tls_cert": options.get("tls_cert").and_then(Value::as_str),
        }))
    }
}
