//! The real [`ObjectProbe`] of `wait.object` (R1.5 PR 10).
//!
//! A pipeline may look only at a storage connection bound to a warehouse of the workspace
//! being run, and only where the Storage router's Browse would let a caller who is not a
//! platform admin look: the key goes through the same `scope_key` (relative to the
//! connection's Key prefix, no traversal, also after percent-decoding, no prefix egret owns in
//! its own bucket) and a listing is filtered through the same `visible`. The probe is read
//! only: one `head` or one `list_first` of at most two keys.
//!
//! Nothing the store says leaves this module: not the bucket, the endpoint, the key nor an
//! error text. A failure is a [`ProbeError`] code, and the log line holds the code only.

use std::sync::Arc;

use async_trait::async_trait;
use egret_controlplane::{key_is_visible, scope_object_key, ScopeRefusal, StorageScope};
use egret_dbt::pipeline_wait::{ObjectProbe, ProbeAnswer, ProbeError, ProbeRequest};
use egret_metastore::Db;
use egret_storage::{StorageConfig, StorageConn, StorageRegistry};
use uuid::Uuid;

/// The secret key of a storage connection, by the id its row keeps.
#[async_trait]
pub trait ConnSecrets: Send + Sync {
    async fn secret_key(&self, secret_ref: Uuid) -> Option<String>;
}

#[async_trait]
impl ConnSecrets for egret_secrets::WorkspaceSecretStore {
    async fn secret_key(&self, secret_ref: Uuid) -> Option<String> {
        self.resolve_basic_auth(None, secret_ref)
            .await
            .ok()
            .map(|(_user, key)| key)
    }
}

pub struct StorageObjectProbe {
    pub db: Db,
    pub registry: StorageRegistry,
    pub secrets: Arc<dyn ConnSecrets>,
    pub scope: StorageScope,
}

impl StorageObjectProbe {
    /// The connection called `name`, only when a warehouse of `workspace` is bound to it. A
    /// connection of another workspace, or one no warehouse uses, is "unknown".
    async fn connection(&self, workspace: Uuid, name: &str) -> Result<StorageConn, ProbeError> {
        let id: Option<Uuid> = sqlx::query_scalar(
            "SELECT c.id FROM storage.storage_connections c \
             WHERE c.name = $2 AND EXISTS ( \
                 SELECT 1 FROM catalog.warehouses w \
                 WHERE w.storage_conn_id = c.id AND w.workspace_id = $1)",
        )
        .bind(workspace)
        .bind(name)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|_| ProbeError::Unavailable)?;
        let id = id.ok_or(ProbeError::LocationUnknown)?;
        match self.registry.get_storage_conn(id).await {
            Ok(Some(c)) => Ok(c),
            Ok(None) => Err(ProbeError::LocationUnknown),
            Err(_) => Err(ProbeError::Unavailable),
        }
    }

    /// Rules 1 and 3 of the spec: the connection, then the key from the bucket root.
    async fn resolve(&self, req: &ProbeRequest<'_>) -> Result<(StorageConn, String), ProbeError> {
        let conn = self.connection(req.workspace, req.location).await?;
        let abs = scope_object_key(
            &self.scope.system,
            &conn.bucket,
            conn.key_prefix.as_deref(),
            req.key,
        )
        .map_err(|r| match r {
            ScopeRefusal::Invalid => ProbeError::KeyInvalid,
            ScopeRefusal::SystemPrefix => ProbeError::NotPermitted,
        })?;
        Ok((conn, abs))
    }
}

#[async_trait]
impl ObjectProbe for StorageObjectProbe {
    async fn check(&self, req: &ProbeRequest<'_>) -> Result<(), ProbeError> {
        self.resolve(req).await.map(|_| ())
    }

    async fn exists(&self, req: &ProbeRequest<'_>) -> Result<ProbeAnswer, ProbeError> {
        let (conn, abs) = self.resolve(req).await?;
        let Some(secret_ref) = conn.secret_ref else {
            return Err(ProbeError::Unavailable);
        };
        let Some(secret_key) = self.secrets.secret_key(secret_ref).await else {
            return Err(ProbeError::Unavailable);
        };
        let cfg = StorageConfig {
            endpoint: conn.endpoint.clone(),
            region: conn.region.clone(),
            bucket: conn.bucket.clone(),
            access_key: conn.access_key.clone(),
            secret_key,
            path_style: conn.path_style,
        };
        let store = self.scope.opener.open(&cfg).await.map_err(|_| {
            tracing::warn!(
                code = "storage_unavailable",
                "wait.object could not open the store"
            );
            ProbeError::Unavailable
        })?;
        if let Some(prefix) = req.key.ends_with('/').then_some(&abs) {
            // Two keys, because the folder placeholder (an object whose key is the prefix)
            // sorts first and does not count.
            let first = store.list_first(prefix, 2).await.map_err(|_| {
                tracing::warn!(code = "storage_unavailable", "wait.object could not list");
                ProbeError::Unavailable
            })?;
            let found = first.iter().any(|o| {
                o.key != *prefix
                    && key_is_visible(
                        &self.scope.system,
                        &conn.bucket,
                        conn.key_prefix.as_deref(),
                        &o.key,
                    )
            });
            return Ok(if found {
                ProbeAnswer::Found
            } else {
                ProbeAnswer::NotYet
            });
        }
        let uri = format!("s3://{}/{abs}", conn.bucket);
        match store.head(&uri).await {
            Ok(Some(size)) if req.min_size.is_none_or(|m| size >= m) => Ok(ProbeAnswer::Found),
            Ok(_) => Ok(ProbeAnswer::NotYet),
            Err(_) => {
                tracing::warn!(code = "storage_unavailable", "wait.object could not head");
                Err(ProbeError::Unavailable)
            }
        }
    }
}
