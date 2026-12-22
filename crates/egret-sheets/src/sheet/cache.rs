//! Per-viewer model cache (S2 spec §4.4): keyed `(workbook, rev, viewer, session)`, LRU with a
//! byte cap. Never shared across viewers: the viewer is part of every key.
//!
//! [`ModelCache::take`] removes the model so one request owns it while it evaluates (IronCalc
//! is synchronous and runs on a blocking thread); the request puts it back under the new rev.

use std::collections::HashMap;
use std::sync::Mutex;

use uuid::Uuid;

use crate::sheet::model::SheetModel;

/// Default byte cap (`sheets.model_cache_mb`, 512 MB).
pub const DEFAULT_CAP_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub workbook: Uuid,
    pub rev: i64,
    pub viewer: Uuid,
    /// Hash of the session token (empty when the caller sent none).
    pub session: String,
}

impl CacheKey {
    /// The key of one viewer's model at one rev; the session token is hashed, never kept.
    pub fn new(workbook: Uuid, rev: i64, viewer: Uuid, session: Option<&str>) -> Self {
        use sha2::{Digest, Sha256};
        let session = session
            .map(|s| {
                Sha256::digest(s.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            workbook,
            rev,
            viewer,
            session,
        }
    }
}

struct Entry {
    model: SheetModel,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct Inner {
    map: HashMap<CacheKey, Entry>,
    bytes: usize,
    tick: u64,
}

pub struct ModelCache {
    cap: usize,
    inner: Mutex<Inner>,
}

impl Default for ModelCache {
    fn default() -> Self {
        Self::new(DEFAULT_CAP_BYTES)
    }
}

impl ModelCache {
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            cap: cap_bytes,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Remove and return the model for `key`.
    pub fn take(&self, key: &CacheKey) -> Option<SheetModel> {
        let mut g = self.lock();
        let e = g.map.remove(key)?;
        g.bytes -= e.bytes;
        Some(e.model)
    }

    /// Store `model` under `key`, evicting least recently used models over the cap. A model
    /// larger than the cap on its own is not kept.
    pub fn put(&self, key: CacheKey, model: SheetModel) {
        let bytes = model.approx_bytes();
        if bytes > self.cap {
            return;
        }
        let mut g = self.lock();
        g.tick += 1;
        let used = g.tick;
        if let Some(old) = g.map.insert(key, Entry { model, bytes, used }) {
            g.bytes -= old.bytes;
        }
        g.bytes += bytes;
        while g.bytes > self.cap {
            let Some(victim) = g
                .map
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(e) = g.map.remove(&victim) {
                g.bytes -= e.bytes;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.lock().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> usize {
        self.lock().bytes
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.lock().map.contains_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::content::Grid;

    fn model() -> SheetModel {
        SheetModel::build(vec![("t1".into(), "S".into(), Grid::default())]).unwrap()
    }

    fn key(viewer: u128, rev: i64) -> CacheKey {
        CacheKey {
            workbook: Uuid::from_u128(1),
            rev,
            viewer: Uuid::from_u128(viewer),
            session: "s".into(),
        }
    }

    #[test]
    fn the_viewer_is_part_of_the_key() {
        let c = ModelCache::default();
        c.put(key(1, 1), model());
        assert!(
            c.take(&key(2, 1)).is_none(),
            "viewer B never gets A's model"
        );
        assert!(c.take(&key(1, 2)).is_none(), "another rev is another model");
        assert!(c.take(&key(1, 1)).is_some());
        assert!(c.is_empty());
    }

    #[test]
    fn least_recently_used_models_are_evicted_over_the_byte_cap() {
        let one = model().approx_bytes();
        let c = ModelCache::new(one * 2);
        c.put(key(1, 1), model());
        c.put(key(2, 1), model());
        // Touch 1 again so 2 is the oldest.
        let m = c.take(&key(1, 1)).unwrap();
        c.put(key(1, 1), m);
        c.put(key(3, 1), model());
        assert_eq!(c.len(), 2);
        assert!(c.contains(&key(1, 1)));
        assert!(
            !c.contains(&key(2, 1)),
            "the least recently used model went first"
        );
        assert!(c.contains(&key(3, 1)));
        assert!(c.bytes() <= one * 2);
    }

    #[test]
    fn a_model_over_the_cap_is_not_kept() {
        let c = ModelCache::new(10);
        c.put(key(1, 1), model());
        assert!(c.is_empty());
        assert_eq!(c.bytes(), 0);
    }
}
