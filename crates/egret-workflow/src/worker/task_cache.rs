//! Package #13b -- honour `taskCache`: skip a task with a valid cache entry and
//! re-emit its stored outputs; store a task's outputs after it succeeds.
//!
//! Divergences from Kestra (all internal; behaviour matches): payload is JSON
//! with an embedded `cached_at` (not zipped Ion); TTL compares `cached_at`
//! (not a store file-mtime); the cache object key is egret-native.
//!
//! The `rendered` value fed to [`cache_key`] is produced by the caller with
//! `crate::models::property::render_value`; this module only hashes it.
//!
//! The object key is built directly from [`FileStore`]'s public fields,
//! mirroring `FileStore::object_uri`'s format: a cache outlives one execution,
//! and `object_uri` only accepts execution-scoped / namespace-file URIs.
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use crate::storage::FileStore;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CachePayload {
    pub cached_at: DateTime<Utc>,
    pub outputs: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CacheOutcome {
    Hit(serde_json::Value),
    Miss,
    Expired,
    Error(String),
}

/// Lowercase-hex SHA-256 of the rendered task form, with the iteration value
/// folded in so each EACH/LOOP iteration caches separately.
pub fn cache_key(rendered: &serde_json::Value, iteration: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical_bytes(rendered));
    hasher.update([0u8]); // domain separator between body and iteration
    hasher.update(iteration.unwrap_or("").as_bytes());
    hex::encode(hasher.finalize())
}

/// Re-serialize with object keys sorted, so equal values hash equally
/// regardless of source key order.
fn canonical_bytes(v: &serde_json::Value) -> Vec<u8> {
    fn canon(v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(m) => {
                let ordered: std::collections::BTreeMap<_, _> =
                    m.iter().map(|(k, val)| (k.clone(), canon(val))).collect();
                serde_json::to_value(ordered).unwrap_or(serde_json::Value::Null)
            }
            serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(canon).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_vec(&canon(v)).unwrap_or_default()
}

/// `{flow_uri_base}/{key}/outputs.json`; `flow_uri_base` is `cache/{flow}`.
pub fn cache_uri(flow_uri_base: &str, key: &str) -> String {
    format!("{flow_uri_base}/{key}/outputs.json")
}

/// `s3://{bucket}/{prefix}{workspace}/{cache_uri}` -- `object_uri`'s format.
fn object_key(fs: &FileStore, workspace: uuid::Uuid, uri: &str) -> String {
    format!(
        "s3://{}/{}{}/{uri}",
        fs.bucket,
        fs.prefix,
        workspace.hyphenated()
    )
}

/// An entry is expired when `now` is strictly past `cached_at + ttl`.
fn is_expired(
    cached_at: DateTime<Utc>,
    ttl: std::time::Duration,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let d = chrono::Duration::from_std(ttl).map_err(|_| "ttl out of range".to_string())?;
    Ok(now > cached_at + d)
}

pub async fn store(
    fs: &FileStore,
    workspace: uuid::Uuid,
    flow_uri_base: &str,
    key: &str,
    outputs: &serde_json::Value,
    now: DateTime<Utc>,
) -> Result<String, String> {
    let uri = cache_uri(flow_uri_base, key);
    let object = object_key(fs, workspace, &uri);
    let payload = CachePayload {
        cached_at: now,
        outputs: outputs.clone(),
    };
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    fs.store
        .put(&object, bytes)
        .await
        .map_err(|e| e.to_string())?;
    Ok(object)
}

pub async fn load(
    fs: &FileStore,
    workspace: uuid::Uuid,
    flow_uri_base: &str,
    key: &str,
    ttl: Option<std::time::Duration>,
    now: DateTime<Utc>,
) -> CacheOutcome {
    let object = object_key(fs, workspace, &cache_uri(flow_uri_base, key));
    let bytes = match fs.store.get(&object).await {
        Ok(b) => b,
        Err(egret_storage::StorageError::NotFound(_)) => return CacheOutcome::Miss,
        Err(e) => return CacheOutcome::Error(e.to_string()),
    };
    let payload: CachePayload = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(e) => return CacheOutcome::Error(e.to_string()),
    };
    if let Some(ttl) = ttl {
        match is_expired(payload.cached_at, ttl, now) {
            Ok(true) => {
                // Best-effort delete so the next run re-executes cleanly.
                let _ = fs.store.delete(&object).await;
                return CacheOutcome::Expired;
            }
            Ok(false) => {}
            Err(e) => return CacheOutcome::Error(e),
        }
    }
    CacheOutcome::Hit(payload.outputs)
}

/// The pre-run lookup for a leaf with `taskCache`: `(hit outputs, key to store
/// under after a successful run)`. Never fails the task -- no cache, an
/// unrenderable spec, no storage, or a store error all mean "run normally".
pub async fn lookup(
    input: &super::TaskInput,
    cache: &crate::models::Cache,
    flow_base: &str,
) -> (Option<serde_json::Value>, Option<String>) {
    if !cache.enabled {
        return (None, None);
    }
    let rendered = match crate::models::property::render_value(
        &input.spec,
        "taskCache",
        &input.render,
    ) {
        // The cache's own settings (`ttl`) are not part of what the task
        // computes, so changing them must not discard an entry.
        Ok(mut v) => {
            if let Some(map) = v.as_object_mut() {
                map.remove("taskCache");
            }
            v
        }
        Err(why) => {
            tracing::warn!(task_id = %input.task_id, "taskCache: not rendered, running uncached: {why}");
            return (None, None);
        }
    };
    // The task's id and type are part of what is hashed (Kestra hashes the whole
    // task), so two tasks of one flow with equal properties do not share an entry.
    let hashed = serde_json::json!({
        "id": input.task_id,
        "type": input.type_id,
        "spec": rendered,
    });
    let key = cache_key(&hashed, input.value.as_deref());
    let Some(fs) = crate::storage::current() else {
        return (None, None);
    };
    match load(
        &fs,
        input.workspace_id,
        flow_base,
        &key,
        cache.ttl,
        Utc::now(),
    )
    .await
    {
        CacheOutcome::Hit(outputs) => (Some(outputs), Some(key)),
        CacheOutcome::Miss | CacheOutcome::Expired => (None, Some(key)),
        CacheOutcome::Error(why) => {
            tracing::error!(task_id = %input.task_id, "taskCache lookup failed, running uncached: {why}");
            (None, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_deterministic_and_order_independent() {
        let a = serde_json::json!({ "x": 1, "y": { "p": 1, "q": 2 } });
        let b = serde_json::json!({ "y": { "q": 2, "p": 1 }, "x": 1 });
        assert_eq!(cache_key(&a, None), cache_key(&b, None));
        assert_eq!(cache_key(&a, None).len(), 64);
    }

    #[test]
    fn key_separates_iterations_and_bodies() {
        let v = serde_json::json!({ "x": 1 });
        assert_ne!(cache_key(&v, Some("a")), cache_key(&v, Some("b")));
        assert_eq!(cache_key(&v, None), cache_key(&v, Some("")));
        assert_ne!(
            cache_key(&serde_json::json!({ "x": 1 }), None),
            cache_key(&serde_json::json!({ "x": 2 }), None)
        );
    }

    #[test]
    fn cache_uri_shape() {
        assert_eq!(cache_uri("cache/f", "abc"), "cache/f/abc/outputs.json");
    }

    #[test]
    fn payload_round_trips() {
        let p = CachePayload {
            cached_at: Utc::now(),
            outputs: serde_json::json!({ "a": [1, 2], "b": "x" }),
        };
        let back: CachePayload = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn ttl_boundary_is_inclusive() {
        let at = Utc::now();
        let ttl = std::time::Duration::from_secs(60);
        let edge = at + chrono::Duration::seconds(60);
        assert_eq!(is_expired(at, ttl, edge), Ok(false));
        assert_eq!(
            is_expired(at, ttl, edge + chrono::Duration::milliseconds(1)),
            Ok(true)
        );
    }
}
