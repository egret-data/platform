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

/// The dbt adapter a project's engine needs, from `query.databases.engine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adapter {
    Trino,
    StarRocks,
}

impl Adapter {
    /// An unknown name is Trino, the only engine before G7.
    pub fn of(engine: &str) -> Self {
        if engine == "starrocks" {
            Adapter::StarRocks
        } else {
            Adapter::Trino
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Adapter::Trino => "trino",
            Adapter::StarRocks => "starrocks",
        }
    }

    /// Whether dbt reads the user's JWT itself. Trino's reaches the engine through the gate's
    /// proxy and never sees it; the StarRocks adapter speaks the MySQL protocol, so it takes the
    /// token from a file in the job pod (decision D1 of the R1.5 plan, G7a).
    pub fn token_reaches_dbt(self) -> bool {
        self == Adapter::StarRocks
    }
}

/// The pinned dbt-starrocks release: the only one with `openid_token_file` (decision D3).
pub const STARROCKS_ADAPTER_PIN: &str = "1.12.3";

/// The `engine` object the session server and the runners expect.
pub fn connection(
    adapter: Adapter,
    host: &str,
    port: i32,
    options: &Value,
    catalog: &str,
    schema: &str,
    id: &EngineIdentity,
) -> Value {
    let verify = options
        .get("verify")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let tls_cert = options.get("tls_cert").and_then(Value::as_str);
    match adapter {
        Adapter::Trino => {
            let scheme = options
                .get("http_scheme")
                .and_then(Value::as_str)
                .unwrap_or("https");
            json!({
                "host": host,
                "port": port,
                "http_scheme": scheme,
                "user": id.username,
                "catalog": catalog,
                "schema": schema,
                "token": id.token,
                "verify": verify,
                "tls_cert": tls_cert,
            })
        }
        // The MySQL port of the FE (:9030); TLS is not optional (the driver refuses the OpenID
        // plugin over a plain connection), so there is no scheme and `verify` stays true unless
        // the registered connection says otherwise.
        Adapter::StarRocks => json!({
            "adapter": "starrocks",
            "host": host,
            "port": port,
            "user": id.username,
            "catalog": catalog,
            "schema": schema,
            "token": id.token,
            "verify": verify,
            "tls_cert": tls_cert,
        }),
    }
}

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

    /// Which adapter the project's engine needs. A database of another workspace answers "not found".
    pub async fn adapter(&self, workspace: Uuid, database: Uuid) -> Result<Adapter> {
        let kind: Option<String> = sqlx::query_scalar(
            "SELECT engine FROM query.databases WHERE id = $1 AND workspace_id = $2",
        )
        .bind(database)
        .bind(workspace)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
        kind.map(|k| Adapter::of(&k))
            .ok_or_else(|| Error::NotFound("the project's engine was not found".into()))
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
        let row: Option<(String, String, i32, Value)> = sqlx::query_as(
            "SELECT engine, host, port, options FROM query.databases \
              WHERE id = $1 AND workspace_id = $2",
        )
        .bind(database)
        .bind(workspace)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
        let Some((engine, host, port, options)) = row else {
            return Err(Error::NotFound("the project's engine was not found".into()));
        };
        Ok(connection(
            Adapter::of(&engine),
            &host,
            port,
            &options,
            catalog,
            schema,
            id,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> EngineIdentity {
        EngineIdentity {
            username: "alice".into(),
            token: "JWT".into(),
        }
    }

    #[test]
    fn the_adapter_comes_from_the_engine_kind() {
        assert_eq!(Adapter::of("starrocks"), Adapter::StarRocks);
        assert_eq!(Adapter::of("trino"), Adapter::Trino);
        assert_eq!(Adapter::of("anything else"), Adapter::Trino);
        assert!(Adapter::StarRocks.token_reaches_dbt());
        assert!(!Adapter::Trino.token_reaches_dbt());
    }

    #[test]
    fn a_trino_connection_is_unchanged_and_a_starrocks_one_is_the_mysql_port_without_a_scheme() {
        let opts = json!({"http_scheme": "http", "verify": false, "tls_cert": "PEM"});
        let t = connection(Adapter::Trino, "h", 8443, &opts, "c", "s", &id());
        assert_eq!(t["http_scheme"], "http");
        assert!(t.get("adapter").is_none(), "{t}");
        let s = connection(Adapter::StarRocks, "h", 9030, &opts, "c", "s", &id());
        assert_eq!(s["adapter"], "starrocks");
        assert_eq!(
            (s["port"].as_i64(), s["user"].as_str()),
            (Some(9030), Some("alice"))
        );
        assert!(s.get("http_scheme").is_none(), "{s}");
        assert_eq!(
            (s["verify"].as_bool(), s["tls_cert"].as_str()),
            (Some(false), Some("PEM"))
        );
        // Verification is on unless the registered connection turns it off.
        let d = connection(Adapter::StarRocks, "h", 9030, &json!({}), "c", "s", &id());
        assert_eq!(d["verify"], true);
    }
}
