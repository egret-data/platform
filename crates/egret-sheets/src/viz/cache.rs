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

use std::collections::{HashMap, VecDeque};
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
    now: Clock,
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
            now: Arc::new(Instant::now),
            inner: Mutex::default(),
        }
    }

    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn with_clock(mut self, now: Clock) -> Self {
        self.now = now;
        self
    }

    pub fn get(&self, key: &VizKey) -> Option<Arc<CachedViz>> {
        self.get_at(key).map(|(v, _)| v)
    }

    /// The answer and when the engine gave it: whatever keeps the answer on must count its age
    /// from then, not from this read.
    pub fn get_at(&self, key: &VizKey) -> Option<(Arc<CachedViz>, Instant)> {
        let now = (self.now)();
        let mut g = self.inner.lock().unwrap();
        g.tick += 1;
        let tick = g.tick;
        let fresh = g
            .map
            .get(key)
            .map(|e| now.saturating_duration_since(e.at) < self.ttl)?;
        if !fresh {
            let e = g.map.remove(key)?;
            g.bytes -= e.bytes;
            return None;
        }
        let e = g.map.get_mut(key)?;
        e.used = tick;
        Some((e.value.clone(), e.at))
    }

    /// Store an answer the engine gave just now; returns it with that time. One bigger than the
    /// whole cap is not kept.
    pub fn put(&self, key: VizKey, value: CachedViz) -> (Arc<CachedViz>, Instant) {
        let bytes = value.weight();
        let (value, at) = (Arc::new(value), (self.now)());
        if bytes > self.cap {
            return (value, at);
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
                value: value.clone(),
                bytes,
                used: tick,
                at,
            },
        );
        (value, at)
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

/// One lookup table of a [`RunEntry`]: its tab name and key, the probe's column names and the viewer's
/// mask flags on them.
#[derive(Debug, Clone, PartialEq)]
pub struct LookupFlags {
    pub name: String,
    /// The lookup tab's key, which a re-run finds it by (names can repeat).
    pub tab_key: String,
    pub columns: Vec<String>,
    pub masked: Vec<Option<bool>>,
}

/// Request key (everything the answer depends on that is known before the engine is asked) →
/// [`RunEntry`]. Holds no rows, only keys into [`VizCache`]; same [`TTL`], and at most `cap`
/// entries (the oldest go first).
///
/// Eviction is amortised O(1): `order` lists keys in insertion order, each tagged with the
/// generation it was stored under. A tag whose generation no longer matches the map (the key was
/// overwritten or removed since) is stale and skipped; `order` is compacted once stale tags
/// outnumber live entries, so it stays within about twice the map's size.
pub struct RunIndex {
    cap: usize,
    ttl: Duration,
    now: Clock,
    inner: Mutex<RunIndexInner>,
}

/// Where the caches of pivot and chart results read the time; tests swap in a clock they move by
/// hand.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

#[derive(Default)]
struct RunIndexInner {
    map: HashMap<VizKey, (RunEntry, Instant, u64)>,
    order: VecDeque<(VizKey, u64)>,
    generation: u64,
}

impl RunIndexInner {
    /// Removes the oldest live entry (expired or not) and the stale tags before it. False when
    /// there is none.
    fn pop_oldest(&mut self) -> bool {
        while let Some((k, g)) = self.order.pop_front() {
            // Unreachable for stale tags today: callers run `oldest_age` first, which drops stale
            // tags. Kept so this stays correct if a caller ever skips it.
            if matches!(self.map.get(&k), Some((_, _, live)) if *live == g) {
                self.map.remove(&k);
                return true;
            }
        }
        false
    }

    /// The oldest live entry's age, dropping stale tags in front of it.
    fn oldest_age(&mut self, now: Instant) -> Option<Duration> {
        while let Some((k, g)) = self.order.front() {
            match self.map.get(k) {
                Some((_, at, live)) if live == g => {
                    return Some(now.saturating_duration_since(*at))
                }
                _ => {
                    self.order.pop_front();
                }
            }
        }
        None
    }

    fn compact_if_needed(&mut self) {
        if self.order.len() > 2 * self.map.len() + 64 {
            let map = &self.map;
            self.order
                .retain(|(k, g)| matches!(map.get(k), Some((_, _, live)) if live == g));
        }
    }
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
            now: Arc::new(Instant::now),
            inner: Mutex::default(),
        }
    }

    #[cfg(test)]
    fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    pub fn with_clock(mut self, now: Clock) -> Self {
        self.now = now;
        self
    }

    pub fn get(&self, key: &VizKey) -> Option<RunEntry> {
        let now = (self.now)();
        let mut g = self.inner.lock().unwrap();
        match g.map.get(key) {
            Some((e, at, _)) if now.saturating_duration_since(*at) < self.ttl => Some(e.clone()),
            Some(_) => {
                g.map.remove(key);
                g.compact_if_needed();
                None
            }
            None => None,
        }
    }

    pub fn put(&self, key: VizKey, entry: RunEntry) {
        let now = (self.now)();
        let mut g = self.inner.lock().unwrap();
        if g.map.len() >= self.cap && !g.map.contains_key(&key) {
            // Expired entries are the oldest ones, so they sit at the front: drop them first.
            while g.oldest_age(now).is_some_and(|age| age >= self.ttl) {
                g.pop_oldest();
            }
            while g.map.len() >= self.cap {
                if !g.pop_oldest() {
                    break;
                }
            }
        }
        g.generation += 1;
        let generation = g.generation;
        g.order.push_back((key.clone(), generation));
        g.map.insert(key, (entry, now, generation));
        g.compact_if_needed();
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Tags in the insertion-order queue, live and stale.
    #[cfg(test)]
    fn queued(&self) -> usize {
        self.inner.lock().unwrap().order.len()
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

    fn entry(fp: &str) -> RunEntry {
        RunEntry {
            key: key(9, fp),
            columns: Vec::new(),
            masked: Vec::new(),
            lookups: Vec::new(),
        }
    }

    #[test]
    fn run_index_evicts_the_oldest_and_keeps_the_newest_past_the_cap() {
        let cap = 64;
        let ix = RunIndex::new(cap);
        for i in 0..cap + 10 {
            ix.put(key(1, &format!("k{i}")), entry(&format!("k{i}")));
        }
        assert_eq!(ix.len(), cap);
        for i in 0..10 {
            assert!(ix.get(&key(1, &format!("k{i}"))).is_none(), "k{i} kept");
        }
        for i in 10..cap + 10 {
            assert_eq!(
                ix.get(&key(1, &format!("k{i}"))),
                Some(entry(&format!("k{i}"))),
                "k{i} evicted"
            );
        }
    }

    #[test]
    fn run_index_overwrite_makes_a_key_the_newest() {
        let ix = RunIndex::new(3);
        ix.put(key(1, "a"), entry("a"));
        ix.put(key(1, "b"), entry("b"));
        ix.put(key(1, "c"), entry("c"));
        ix.put(key(1, "a"), entry("a2"));
        assert_eq!(ix.len(), 3);
        ix.put(key(1, "d"), entry("d"));
        assert!(ix.get(&key(1, "b")).is_none());
        assert_eq!(ix.get(&key(1, "a")), Some(entry("a2")));
        assert!(ix.get(&key(1, "c")).is_some());
        assert!(ix.get(&key(1, "d")).is_some());
    }

    #[test]
    fn run_index_drops_expired_entries_at_the_cap() {
        let ix = RunIndex::new(4).with_ttl(Duration::from_millis(0));
        for i in 0..4 {
            ix.put(key(1, &format!("k{i}")), entry("x"));
        }
        ix.put(key(1, "new"), entry("x"));
        assert_eq!(ix.len(), 1, "every expired entry goes, not only the oldest");
    }

    #[test]
    fn run_index_queue_stays_bounded_under_overwrites() {
        let ix = RunIndex::new(16);
        for _ in 0..10_000 {
            ix.put(key(1, "same"), entry("x"));
        }
        assert_eq!(ix.len(), 1);
        assert!(
            ix.queued() <= 2 * ix.len() + 65,
            "queue grew to {}",
            ix.queued()
        );
    }

    #[test]
    fn run_index_a_refreshed_key_does_not_shield_expired_ones_behind_it() {
        // `a` is stored first, then refreshed after `b` and `c` expired: its stale first tag must
        // not stop the expiry sweep, which would leave `c` behind. A test clock, so no sleep.
        let start = Instant::now();
        let now = Arc::new(Mutex::new(start));
        let clock = now.clone();
        let ix = RunIndex::new(3).with_clock(Arc::new(move || *clock.lock().unwrap()));
        ix.put(key(1, "a"), entry("a"));
        ix.put(key(1, "b"), entry("b"));
        ix.put(key(1, "c"), entry("c"));
        *now.lock().unwrap() = start + TTL;
        ix.put(key(1, "a"), entry("a2"));
        ix.put(key(1, "d"), entry("d"));
        assert_eq!(ix.len(), 2, "b and c expired and both go");
    }
}
