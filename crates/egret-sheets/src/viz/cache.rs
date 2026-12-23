//! Per-viewer cache of viz results (S3 spec §4.3, §11): LRU with a byte cap
//! (`EGRET_SHEETS__VIZ_CACHE_MB`) and a short TTL.
//!
//! The viewer is part of every key, so one viewer's rows are never served to another. The key
//! has no permission version: a changed engine grant shows within [`TTL`] at the latest, the
//! same bound the S2 model cache keeps for lifted values. Egret's own source rights and the
//! session are checked before every lookup, and the viewer's mask flags (the source's and each
//! lookup table's) on every hit.
//!
//! [`RunIndex`] lets a re-run reach its answer before the column probes (L1): it maps what the
//! request alone decides to the [`VizKey`] the probed plan produced, plus the probe's column
//! names and mask flags, which the hit re-checks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::dto::{VizColumn, VizWarning};

/// How long an answer is served.
pub const TTL: Duration = Duration::from_secs(60);

/// What identifies one cached answer. The viewer is part of every key, and so are the session's
/// pins: a Refresh opens a new session with new pins, which misses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VizKey {
    pub viewer: Uuid,
    pub workspace: Uuid,
    pub database: Uuid,
    pub pins: String,
    pub fingerprint: String,
}

/// An answer, as the engine gave it (before `data_as_of`).
#[derive(Debug, Clone, PartialEq)]
pub struct CachedViz {
    pub columns: Vec<VizColumn>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub truncated: bool,
    pub warnings: Vec<VizWarning>,
    pub masked_fields: Vec<String>,
}

impl CachedViz {
    fn weight(&self) -> usize {
        let cells: usize = self
            .rows
            .iter()
            .map(|r| serde_json::to_string(r).map_or(64, |s| s.len()))
            .sum();
        cells + 256 + self.warnings.len() * 128
    }
}

struct Entry {
    value: Arc<CachedViz>,
    bytes: usize,
    used: u64,
    at: Instant,
}

#[derive(Default)]
struct Inner {
    map: HashMap<VizKey, Entry>,
    bytes: usize,
    tick: u64,
}

pub struct VizCache {
    cap: usize,
    ttl: Duration,
    inner: Mutex<Inner>,
}

impl Default for VizCache {
    fn default() -> Self {
        Self::new(64 * 1024 * 1024)
    }
}

impl VizCache {
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            cap: cap_bytes,
            ttl: TTL,
            inner: Mutex::default(),
        }
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn get(&self, key: &VizKey) -> Option<Arc<CachedViz>> {
        let mut g = self.inner.lock().unwrap();
        g.tick += 1;
        let tick = g.tick;
        let fresh = g.map.get(key).map(|e| e.at.elapsed() < self.ttl)?;
        if !fresh {
            let e = g.map.remove(key)?;
            g.bytes -= e.bytes;
            return None;
        }
        let e = g.map.get_mut(key)?;
        e.used = tick;
        Some(e.value.clone())
    }

    /// Store an answer. One bigger than the whole cap is not kept.
    pub fn put(&self, key: VizKey, value: CachedViz) {
        let bytes = value.weight();
        if bytes > self.cap {
            return;
        }
        let mut g = self.inner.lock().unwrap();
        g.tick += 1;
        let tick = g.tick;
        if let Some(old) = g.map.remove(&key) {
            g.bytes -= old.bytes;
        }
        while g.bytes + bytes > self.cap {
            let Some(oldest) = g
                .map
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(e) = g.map.remove(&oldest) {
                g.bytes -= e.bytes;
            }
        }
        g.bytes += bytes;
        g.map.insert(
            key,
            Entry {
                value: Arc::new(value),
                bytes,
                used: tick,
                at: Instant::now(),
            },
        );
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What a re-run finds in [`RunIndex`]: the key of the answer the probed run stored, and the
/// probe's column names and the viewer's mask flags on them at that time, for the source and
/// for each lookup table its calculated columns read.
#[derive(Debug, Clone, PartialEq)]
pub struct RunEntry {
    pub key: VizKey,
    pub columns: Vec<String>,
    pub masked: Vec<Option<bool>>,
    pub lookups: Vec<LookupFlags>,
}

/// One lookup table of a [`RunEntry`]: its tab name, the probe's column names and the viewer's
/// mask flags on them.
#[derive(Debug, Clone, PartialEq)]
pub struct LookupFlags {
    pub name: String,
    pub columns: Vec<String>,
    pub masked: Vec<Option<bool>>,
}

/// Request key (everything the answer depends on that is known before the engine is asked) →
/// [`RunEntry`]. Holds no rows, only keys into [`VizCache`]; same [`TTL`], and at most `cap`
/// entries (the oldest go first).
pub struct RunIndex {
    cap: usize,
    ttl: Duration,
    inner: Mutex<HashMap<VizKey, (RunEntry, Instant)>>,
}

impl Default for RunIndex {
    fn default() -> Self {
        Self::new(16_384)
    }
}

impl RunIndex {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            ttl: TTL,
            inner: Mutex::default(),
        }
    }

    pub fn get(&self, key: &VizKey) -> Option<RunEntry> {
        let mut g = self.inner.lock().unwrap();
        match g.get(key) {
            Some((e, at)) if at.elapsed() < self.ttl => Some(e.clone()),
            Some(_) => {
                g.remove(key);
                None
            }
            None => None,
        }
    }

    pub fn put(&self, key: VizKey, entry: RunEntry) {
        let mut g = self.inner.lock().unwrap();
        if g.len() >= self.cap && !g.contains_key(&key) {
            let ttl = self.ttl;
            g.retain(|_, (_, at)| at.elapsed() < ttl);
            while g.len() >= self.cap {
                let Some(oldest) = g
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                g.remove(&oldest);
            }
        }
        g.insert(key, (entry, Instant::now()));
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(viewer: u128, fp: &str) -> VizKey {
        VizKey {
            viewer: Uuid::from_u128(viewer),
            workspace: Uuid::from_u128(1),
            database: Uuid::from_u128(2),
            pins: "p".into(),
            fingerprint: fp.into(),
        }
    }

    fn val(n: usize) -> CachedViz {
        CachedViz {
            columns: Vec::new(),
            rows: (0..n).map(|i| vec![json!(i)]).collect(),
            truncated: false,
            warnings: Vec::new(),
            masked_fields: Vec::new(),
        }
    }

    #[test]
    fn the_viewer_is_part_of_the_key() {
        let c = VizCache::new(1 << 20);
        c.put(key(1, "f"), val(1));
        assert!(c.get(&key(1, "f")).is_some());
        assert!(c.get(&key(2, "f")).is_none());
    }

    #[test]
    fn least_recently_used_goes_first_when_over_the_cap() {
        let one = val(10).weight();
        let c = VizCache::new(one * 2 + 10);
        c.put(key(1, "a"), val(10));
        c.put(key(1, "b"), val(10));
        assert!(c.get(&key(1, "a")).is_some()); // a is now newer than b
        c.put(key(1, "c"), val(10));
        assert!(c.get(&key(1, "b")).is_none(), "b was the least recent");
        assert!(c.get(&key(1, "a")).is_some());
        assert!(c.get(&key(1, "c")).is_some());
    }

    #[test]
    fn an_answer_bigger_than_the_cap_is_not_kept() {
        let c = VizCache::new(100);
        c.put(key(1, "a"), val(1000));
        assert!(c.is_empty());
    }

    #[test]
    fn an_old_answer_expires() {
        let c = VizCache::new(1 << 20).with_ttl(Duration::from_millis(0));
        c.put(key(1, "a"), val(1));
        assert!(c.get(&key(1, "a")).is_none());
        assert!(c.is_empty());
    }
}
