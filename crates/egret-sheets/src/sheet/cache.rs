//! Per-viewer model cache (S2 spec §4.4): keyed `(workbook, rev, viewer, session, pins)`, LRU with a
//! byte cap. Never shared across viewers: the viewer is part of every key.
//!
//! [`ModelCache::take`] removes the model so one request owns it while it evaluates (IronCalc
//! is synchronous and runs on a blocking thread); the request puts it back under the new rev.
//! A model out of the cache still counts toward the byte cap while a request holds it
//! ([`ModelCache::hold`]), and saving or reading a rev drops every cached model of older revs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::sheet::model::SheetModel;

/// Default byte cap (`sheets.model_cache_mb`, 512 MB).
pub const DEFAULT_CAP_BYTES: usize = 512 * 1024 * 1024;

/// How long a model holding lifted engine values is served. The key carries no permission
/// version, so a change of the viewer's access shows within this time at the latest.
pub const DEFAULT_LIFT_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// How long the formula rules of a tab are not tried again after they ran out of time: every try
/// costs the viewer their model.
pub const SLOW_RULES_TTL: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub workbook: Uuid,
    pub rev: i64,
    pub viewer: Uuid,
    /// Hash of the session token (empty when the caller sent none).
    pub session: String,
    /// Hash of the snapshots the model's lifts read at. A new refresh point changes neither the
    /// rev nor the session, so without this a model of the old point would answer for it.
    pub pins: String,
}

fn hex_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl CacheKey {
    /// The key of one viewer's model at one rev, read at `pins`; the session token is hashed,
    /// never kept.
    pub fn new(
        workbook: Uuid,
        rev: i64,
        viewer: Uuid,
        session: Option<&str>,
        pins: &BTreeMap<String, i64>,
    ) -> Self {
        let session = session
            .map(|s| hex_digest(s.as_bytes()))
            .unwrap_or_default();
        let pins = if pins.is_empty() {
            String::new()
        } else {
            hex_digest(format!("{pins:?}").as_bytes())
        };
        Self {
            workbook,
            rev,
            viewer,
            session,
            pins,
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
    /// Bytes of models requests hold outside the map.
    in_use: usize,
    /// Sheet tabs whose formula rules ran out of time, and when (G7b).
    slow_rules: HashMap<(CacheKey, String), std::time::Instant>,
    tick: u64,
}

/// Bytes of one model a request holds outside the cache; released on drop.
pub struct InUse {
    cache: Arc<ModelCache>,
    bytes: usize,
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut g = self.cache.lock();
        g.in_use = g.in_use.saturating_sub(self.bytes);
    }
}

pub struct ModelCache {
    cap: usize,
    /// How long a model that holds lifted engine values may be served.
    lift_ttl: std::time::Duration,
    now: crate::viz::cache::Clock,
    inner: Mutex<Inner>,
    /// Workbooks edited together: a newer revision keeps other viewers' models to advance them.
    keep_older: Mutex<HashSet<Uuid>>,
}

impl Default for ModelCache {
    fn default() -> Self {
        Self::new(DEFAULT_CAP_BYTES)
    }
}

impl ModelCache {
    pub fn new(cap_bytes: usize) -> Self {
        Self::with_lift_ttl(cap_bytes, DEFAULT_LIFT_TTL)
    }

    pub fn with_lift_ttl(cap_bytes: usize, lift_ttl: std::time::Duration) -> Self {
        Self {
            cap: cap_bytes,
            lift_ttl,
            now: Arc::new(std::time::Instant::now),
            inner: Mutex::new(Inner::default()),
            keep_older: Mutex::new(HashSet::new()),
        }
    }

    /// Tests move the time by hand.
    pub fn with_clock(mut self, now: crate::viz::cache::Clock) -> Self {
        self.now = now;
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Mark `workbook` as edited together: a newer revision keeps other viewers' models, so a
    /// co-editing read can advance them instead of building again.
    pub fn keep_older(&self, workbook: Uuid) {
        self.keep_older
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(workbook);
    }

    /// Whether `workbook` is edited together (its older models are kept for advance).
    pub fn keeps_older(&self, workbook: Uuid) -> bool {
        self.keep_older
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&workbook)
    }

    /// Remove and return the model for `key`. The caller read `key.rev` as current, so every
    /// cached model of an older rev of the workbook goes too; in co-edit mode other viewers'
    /// models stay so the read path can advance them.
    pub fn take(&self, key: &CacheKey) -> Option<SheetModel> {
        let mut g = self.lock();
        if !self.keeps_older(key.workbook) {
            Self::drop_older(&mut g, key);
        }
        self.take_entry(&mut g, key)
    }

    /// [`Self::take`] without dropping older revisions: a co-editing read takes the model of the
    /// rev it has and, on a miss, advances an older one with [`Self::take_older`].
    pub fn take_keeping_older(&self, key: &CacheKey) -> Option<SheetModel> {
        let mut g = self.lock();
        self.take_entry(&mut g, key)
    }

    /// Remove and return the newest model this viewer's `key` has at an older rev, with that rev
    /// (`key` without its rev). Only the same viewer, session and pins match: one person's model
    /// never serves another.
    pub fn take_older(&self, key: &CacheKey) -> Option<(i64, SheetModel)> {
        let mut g = self.lock();
        let found = g
            .map
            .keys()
            .filter(|k| {
                k.workbook == key.workbook
                    && k.viewer == key.viewer
                    && k.session == key.session
                    && k.pins == key.pins
                    && k.rev < key.rev
            })
            .max_by_key(|k| k.rev)
            .cloned()?;
        let rev = found.rev;
        let e = g.map.remove(&found)?;
        g.bytes -= e.bytes;
        // Lifted values were read as the viewer at one moment, and nothing in the key says
        // whether their access has changed since: past the TTL the model is rebuilt, however
        // often it advanced.
        if e.model
            .lifted_since()
            .is_some_and(|t| (self.now)().saturating_duration_since(t) >= self.lift_ttl)
        {
            return None;
        }
        Some((rev, e.model))
    }

    fn take_entry(&self, g: &mut Inner, key: &CacheKey) -> Option<SheetModel> {
        let e = g.map.remove(key)?;
        g.bytes -= e.bytes;
        // Lifted values were read as the viewer at one moment, and nothing in the key says
        // whether their access has changed since: past the TTL the model is rebuilt.
        if e.model
            .lifted_since()
            .is_some_and(|t| (self.now)().saturating_duration_since(t) >= self.lift_ttl)
        {
            return None;
        }
        Some(e.model)
    }

    /// Count `bytes` of a model a request holds outside the cache toward the cap until the
    /// returned guard drops, evicting cached models to make room.
    pub fn hold(self: &Arc<Self>, bytes: usize) -> InUse {
        let mut g = self.lock();
        g.in_use += bytes;
        Self::evict(&mut g, self.cap);
        InUse {
            cache: self.clone(),
            bytes,
        }
    }

    /// Drop every cached model of an older rev of `key`'s workbook.
    fn drop_older(g: &mut Inner, key: &CacheKey) {
        let stale: Vec<CacheKey> = g
            .map
            .keys()
            .filter(|k| k.workbook == key.workbook && k.rev < key.rev)
            .cloned()
            .collect();
        for k in stale {
            if let Some(e) = g.map.remove(&k) {
                g.bytes -= e.bytes;
            }
        }
    }

    fn evict(g: &mut Inner, cap: usize) {
        while g.bytes + g.in_use > cap {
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

    /// Store `model` under `key`, dropping every model of an older rev of the workbook and
    /// evicting least recently used models while cached plus held bytes are over the cap. A
    /// model larger than the cap on its own is not kept, nor one an engine failure left without
    /// a table's numbers.
    pub fn put(&self, key: CacheKey, model: SheetModel) {
        let bytes = model.approx_bytes();
        let mut g = self.lock();
        if !self.keeps_older(key.workbook) {
            Self::drop_older(&mut g, &key);
        }
        if bytes > self.cap || model.unsettled() {
            return;
        }
        g.tick += 1;
        let used = g.tick;
        if let Some(old) = g.map.insert(key, Entry { model, bytes, used }) {
            g.bytes -= old.bytes;
        }
        g.bytes += bytes;
        // The new model itself may go if held models leave no room for it.
        Self::evict(&mut g, self.cap);
    }

    /// The formula rules of `tab` ran out of time on the model of `key`.
    pub fn note_slow_rules(&self, key: &CacheKey, tab: &str) {
        let now = (self.now)();
        let mut g = self.lock();
        g.slow_rules
            .retain(|_, at| now.saturating_duration_since(*at) < SLOW_RULES_TTL);
        g.slow_rules.insert((key.clone(), tab.to_string()), now);
    }

    /// Whether they did within [`SLOW_RULES_TTL`]. An edit makes another key.
    pub fn has_slow_rules(&self, key: &CacheKey, tab: &str) -> bool {
        let now = (self.now)();
        let g = self.lock();
        let at = g.slow_rules.get(&(key.clone(), tab.to_string()));
        at.is_some_and(|at| now.saturating_duration_since(*at) < SLOW_RULES_TTL)
    }

    /// Bytes of models requests hold outside the cache.
    pub fn in_use(&self) -> usize {
        self.lock().in_use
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
            pins: String::new(),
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
        assert!(c.take(&key(1, 0)).is_none(), "another rev is another model");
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
    fn saving_a_rev_drops_cached_models_of_older_revs_for_every_viewer() {
        let c = ModelCache::default();
        c.put(key(1, 1), model());
        c.put(key(2, 1), model());
        c.put(key(2, 2), model());
        let other = CacheKey {
            workbook: Uuid::from_u128(99),
            ..key(1, 1)
        };
        c.put(other.clone(), model());
        c.put(key(1, 3), model());
        assert!(c.contains(&key(1, 3)));
        assert!(!c.contains(&key(1, 1)), "older rev, same viewer");
        assert!(!c.contains(&key(2, 1)), "older rev, other viewer");
        assert!(!c.contains(&key(2, 2)), "older rev, other viewer");
        assert!(c.contains(&other), "other workbooks keep theirs");
        assert_eq!(c.len(), 2);
        assert_eq!(c.bytes(), 2 * model().approx_bytes());
    }

    #[test]
    fn in_coedit_mode_a_newer_rev_keeps_other_viewers_models() {
        let c = ModelCache::default();
        let wb = Uuid::from_u128(1);
        c.keep_older(wb);
        assert!(c.keeps_older(wb));
        c.put(key(1, 1), model());
        c.put(key(2, 2), model());
        let other = CacheKey {
            workbook: Uuid::from_u128(99),
            ..key(1, 1)
        };
        c.put(other.clone(), model());
        c.put(key(1, 3), model());
        assert!(c.contains(&key(1, 3)));
        assert!(
            c.contains(&key(1, 1)),
            "co-editing keeps the same viewer's old rev too"
        );
        assert!(
            c.contains(&key(2, 2)),
            "another viewer's model is kept for advance"
        );
        assert!(c.contains(&other), "other workbooks keep theirs");
        // A read of a newer rev does not drop them either.
        assert!(c.take(&key(1, 4)).is_none());
        assert!(c.contains(&key(1, 3)));
        assert!(c.contains(&key(2, 2)));
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn models_held_by_requests_count_toward_the_cap() {
        let one = model().approx_bytes();
        let c = Arc::new(ModelCache::new(one * 2));
        c.put(key(1, 1), model());
        c.put(key(2, 1), model());
        assert_eq!(c.len(), 2);
        let held = c.hold(one);
        assert_eq!(c.in_use(), one);
        assert_eq!(c.len(), 1, "holding a model evicts the oldest cached one");
        assert!(!c.contains(&key(1, 1)));
        c.put(key(3, 1), model());
        assert_eq!(c.len(), 1, "cached + held never pass the cap");
        assert!(c.bytes() + c.in_use() <= one * 2);
        drop(held);
        assert_eq!(c.in_use(), 0);
        c.put(key(4, 1), model());
        assert_eq!(c.len(), 2, "room again once the request let go");
    }

    #[test]
    fn a_model_over_the_cap_is_not_kept() {
        let c = ModelCache::new(10);
        c.put(key(1, 1), model());
        assert!(c.is_empty());
        assert_eq!(c.bytes(), 0);
    }

    #[test]
    fn reading_a_newer_rev_drops_cached_models_of_older_revs() {
        let c = ModelCache::default();
        c.put(key(1, 1), model());
        c.put(key(2, 1), model());
        let other = CacheKey {
            workbook: Uuid::from_u128(99),
            ..key(1, 1)
        };
        c.put(other.clone(), model());
        // Viewer 3 reads rev 2 (saved elsewhere): nothing to take, and rev 1 goes for everyone.
        assert!(c.take(&key(3, 2)).is_none());
        assert!(!c.contains(&key(1, 1)));
        assert!(!c.contains(&key(2, 1)));
        assert!(c.contains(&other), "other workbooks keep theirs");
        assert_eq!(c.len(), 1);
        assert_eq!(c.bytes(), model().approx_bytes());
        // A read of the current rev keeps the newer models of other viewers.
        c.put(key(1, 2), model());
        c.put(key(2, 2), model());
        assert!(c.take(&key(1, 2)).is_some());
        assert!(c.contains(&key(2, 2)));
    }

    #[test]
    fn take_older_matches_only_the_same_viewer_session_and_pins_at_an_older_rev() {
        let c = ModelCache::default();
        c.put(key(1, 1), model());
        c.put(key(2, 1), model());
        let other_session = CacheKey {
            session: "t".into(),
            ..key(1, 1)
        };
        let other_pins = CacheKey {
            pins: "p".into(),
            ..key(1, 1)
        };
        c.put(other_session.clone(), model());
        c.put(other_pins.clone(), model());
        assert!(c.take_older(&key(1, 1)).is_none(), "nothing older");
        let (rev, m) = c.take_older(&key(1, 3)).expect("viewer 1 at rev 1");
        assert_eq!(rev, 1);
        assert!(c.contains(&other_session), "another session is not taken");
        assert!(c.contains(&other_pins), "other pins are not taken");
        let (rev, _) = c.take_older(&key(2, 3)).expect("viewer 2 has its own");
        assert_eq!(rev, 1);
        let newer = CacheKey {
            rev: 5,
            ..key(1, 1)
        };
        c.put(newer.clone(), m);
        assert!(
            c.take_older(&key(1, 4)).is_none(),
            "a newer model is not older"
        );
        assert!(c.contains(&newer), "a newer model is never taken as older");
    }
}
