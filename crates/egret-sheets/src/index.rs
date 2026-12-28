//! Boundary index: the sorted-key cache that makes a jump past the first screen
//! a bounded seek instead of a full scan (spec §6, decision S1-5/S1-6).
//!
//! The cache is keyed by everything that changes where a row sits for a viewer:
//! the tab's source, the sort order, the filters, the viewer principal, the
//! policy fingerprint and the pinned Iceberg snapshot ids. Any change yields a
//! new key, so a stale index can only be served when *none* of those moved.
//!
//! The index is built over the **filtered** row set (the caller passes the
//! compiled filter SQL and its bound params), so ordinals and the total match what
//! the viewer sees.
//!
//! A build that passes [`BUILD_BUDGET`] lets the request answer `202
//! {building, progress}` (decision S1-6) while the build keeps running. A build
//! that panics or exceeds [`CacheLimits::build_deadline`] is marked `Failed`
//! rather than leaving the slot `Building` forever; failures are retried after
//! [`CacheLimits::failed_backoff`], and the cache is bounded to
//! [`CacheLimits::max_entries`].

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::ColumnMeta as EngineColumn;
use egret_query_api::Param;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::time::{sleep, Instant};
use uuid::Uuid;

use crate::deep::key_candidates;
use crate::dto::{FilterSpec, SortDir, SortSpec, ValidationError};
use crate::seek::{Literal, SortKey};

/// Boundary entries are every this-many-th sort key (spec S1-5).
pub const BOUNDARY_STEP: u64 = 10_000;

/// A window request waits this long for a cold index before answering `202`.
pub const BUILD_BUDGET: Duration = Duration::from_secs(3);

/// The per-viewer policy-fingerprint fallback window (spec §9).
pub const POLICY_TTL_SECS: i64 = 600;

const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Operational bounds for the boundary-index cache.
#[derive(Debug, Clone, Copy)]
pub struct CacheLimits {
    /// Maximum cached entries before the oldest ready/failed entry is evicted.
    pub max_entries: usize,
    /// How long a failed build is reported before the next request retries it.
    pub failed_backoff: Duration,
    /// A build running longer than this is aborted and marked failed.
    pub build_deadline: Duration,
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            max_entries: 256,
            failed_backoff: Duration::from_secs(5),
            build_deadline: Duration::from_secs(300),
        }
    }
}

/// What scopes a cached boundary index to one viewer's visible row order.
///
/// The Cedar/Ranger evaluator does not expose a stable hash of the effective
/// row filters and masks in S1 (spec §9), so the fallback is used: the cache is
/// already keyed by the viewer principal, and [`PolicyFingerprint::fallback`]
/// adds a 10-minute time bucket so a policy change is picked up within the TTL
/// even when the principal is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum PolicyFingerprint {
    /// A stable hash from a future evaluator.
    Evaluator(String),
    /// Per-viewer fallback, rebuilt once per [`POLICY_TTL_SECS`] window.
    ViewerTtl { window: i64 },
}

impl PolicyFingerprint {
    /// The S1 fallback bucket for `now`.
    pub fn fallback(now: DateTime<Utc>) -> Self {
        PolicyFingerprint::ViewerTtl {
            window: now.timestamp() / POLICY_TTL_SECS,
        }
    }
}

/// Everything that scopes one cached boundary index (spec S1-5).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoundaryIndexKey {
    /// The workspace and database the statements run against: a tab whose
    /// source moved to another database must not reuse the old index.
    pub workspace_id: Uuid,
    pub database_id: Uuid,
    pub workbook_id: Uuid,
    pub tab: String,
    /// The `FROM …` source (pinned form included).
    pub source_sql: String,
    pub sort: Vec<SortSpec>,
    pub filters: Vec<FilterSpec>,
    pub viewer: Uuid,
    pub policy: PolicyFingerprint,
    pub snapshot_ids: Vec<i64>,
    /// The full ORDER BY column list (sort, then the tie-breaker): an index is
    /// only valid for the order it was built in, and the tie-breaker can differ
    /// between a proven unique key and every column.
    pub order: Vec<String>,
    /// Fingerprint of the tab's compiled calculated columns (`crate::calc::CalcPlan`); empty
    /// without any, so keys of tabs without calculated columns are unchanged. A changed formula
    /// sorts or filters differently and must not reuse an old index.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub calc: String,
}

impl BoundaryIndexKey {
    /// SHA-256 hex of the canonical JSON of every input. Change any input and
    /// the key changes.
    pub fn cache_key(&self) -> String {
        let canonical = serde_json::to_vec(self).expect("boundary index key serialises");
        hex::encode(Sha256::digest(canonical))
    }

    /// The workbook, tab and viewer this index belongs to (refresh evicts by it).
    pub fn scope(&self) -> IndexScope {
        IndexScope {
            workbook_id: self.workbook_id,
            tab: self.tab.clone(),
            viewer: self.viewer,
        }
    }
}

/// One viewer's view of one tab: every cached index for it, whatever the
/// source pin, sort, filters or policy bucket, is dropped on refresh.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IndexScope {
    pub workbook_id: Uuid,
    pub tab: String,
    pub viewer: Uuid,
}

/// One built boundary index: the sort-key values every [`BOUNDARY_STEP`] rows
/// of the filtered window, how many rows tying each of them come before it, and
/// the filtered total.
///
/// Cache-capacity caveat: when the cache is at its cap and every other slot is
/// `Building` (which is never evicted), a freshly completed index is itself the
/// only evictable slot and is dropped on insert (see
/// `BoundaryIndexCache::enforce_capacity`). Callers then keep seeing `Building`
/// for that key and must treat it as "not ready yet", not as a stuck build.
///
/// An empty filtered set yields no rows from the engine, so a
/// [`BoundaryFetcher`] must read "no rows" as `total = 0` with no keys (not as
/// an error and not as "still building").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundaryIndex {
    pub keys: Vec<Vec<Literal>>,
    /// `dups[i]`: rows equal to `keys[i]` on every sort key that sit before the
    /// row at ordinal `i * step`. A seek reads from the first row of the tie run
    /// and skips this many more, so ties across a boundary are exact.
    pub dups: Vec<u64>,
    pub total: u64,
    pub step: u64,
}

impl BoundaryIndex {
    /// `dups` is parallel to `keys` (a missing entry is 0, a source without ties).
    pub fn new(keys: Vec<Vec<Literal>>, mut dups: Vec<u64>, total: u64, step: u64) -> Self {
        dups.resize(keys.len(), 0);
        Self {
            keys,
            dups,
            total,
            step,
        }
    }
}

/// Fetches boundary entries from the engine for a tab's source, sort and filters.
#[async_trait::async_trait]
pub trait BoundaryFetcher: Send + Sync {
    /// Run `sql` with `params` bound, reporting 0..=100 into `progress`, and
    /// return the entries plus the filtered total.
    async fn fetch_boundaries(
        &self,
        sql: &str,
        params: &[Param],
        progress: &AtomicU8,
    ) -> Result<BoundaryIndex, String>;
}

/// The result of asking for a tab's boundary index.
#[derive(Debug, Clone, PartialEq)]
pub enum BuildOutcome {
    /// The index is ready; the window can be served.
    Ready(Arc<BoundaryIndex>),
    /// Still building past the budget: answer `202 { building, progress }`.
    Building { progress: f32 },
}

/// A snapshot of a cache entry.
#[derive(Debug, Clone, PartialEq)]
pub enum CacheStatus {
    Missing,
    Building { progress: f32 },
    Ready(Arc<BoundaryIndex>),
    Failed(String),
}

impl CacheStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, CacheStatus::Ready(_))
    }
}

enum Slot {
    Building(Arc<AtomicU8>),
    Ready {
        index: Arc<BoundaryIndex>,
        seq: u64,
    },
    Failed {
        message: String,
        retry_at: Instant,
        seq: u64,
    },
}

/// In-memory boundary-index cache, keyed by [`BoundaryIndexKey::cache_key`].
pub struct BoundaryIndexCache {
    inner: Mutex<HashMap<String, Slot>>,
    /// Cache key → owner scope, for [`BoundaryIndexCache::evict_scope`]. Always
    /// locked after `inner`.
    scopes: Mutex<HashMap<String, IndexScope>>,
    /// Keys whose running build was invalidated by [`Self::evict_scope`]: the
    /// slot stays (no twin engine query) but the result is dropped, not cached.
    /// Always locked after `inner`.
    stale: Mutex<HashSet<String>>,
    limits: CacheLimits,
    next_seq: AtomicU64,
}

impl Default for BoundaryIndexCache {
    fn default() -> Self {
        Self::with_limits(CacheLimits::default())
    }
}

enum Begin {
    Started(Arc<AtomicU8>),
    Building(Arc<AtomicU8>),
    Ready(Arc<BoundaryIndex>),
    Failed(String),
}

impl BoundaryIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: CacheLimits) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            scopes: Mutex::new(HashMap::new()),
            stale: Mutex::new(HashSet::new()),
            limits,
            next_seq: AtomicU64::new(0),
        }
    }

    pub fn entry_count(&self) -> usize {
        self.inner
            .lock()
            .expect("boundary index cache poisoned")
            .len()
    }

    pub fn status(&self, cache_key: &str) -> CacheStatus {
        let map = self.inner.lock().expect("boundary index cache poisoned");
        match map.get(cache_key) {
            None => CacheStatus::Missing,
            Some(Slot::Building(progress)) => CacheStatus::Building {
                progress: percent(progress),
            },
            Some(Slot::Ready { index, .. }) => CacheStatus::Ready(Arc::clone(index)),
            Some(Slot::Failed {
                message, retry_at, ..
            }) => {
                if Instant::now() >= *retry_at {
                    CacheStatus::Missing
                } else {
                    CacheStatus::Failed(message.clone())
                }
            }
        }
    }

    /// Drop a cached Ready/Failed entry (e.g. on refresh) and its scope tag. A
    /// `Building` slot is kept: its task would otherwise write into a missing
    /// slot and a second request would start a duplicate build.
    pub fn evict(&self, cache_key: &str) {
        let mut map = self.inner.lock().expect("boundary index cache poisoned");
        if matches!(map.get(cache_key), Some(Slot::Building(_))) {
            return;
        }
        map.remove(cache_key);
        self.scopes
            .lock()
            .expect("boundary index scopes poisoned")
            .remove(cache_key);
        self.stale
            .lock()
            .expect("boundary index stale set poisoned")
            .remove(cache_key);
    }

    /// Record which workbook, tab and viewer `cache_key` belongs to.
    pub fn tag(&self, cache_key: &str, scope: IndexScope) {
        let _map = self.inner.lock().expect("boundary index cache poisoned");
        self.scopes
            .lock()
            .expect("boundary index scopes poisoned")
            .insert(cache_key.to_string(), scope);
    }

    /// Drop every entry tagged with `scope` (refresh: the viewer's indexes for
    /// that tab). Returns how many entries were dropped.
    pub fn evict_scope(&self, scope: &IndexScope) -> usize {
        let mut map = self.inner.lock().expect("boundary index cache poisoned");
        let mut scopes = self.scopes.lock().expect("boundary index scopes poisoned");
        let keys: Vec<String> = scopes
            .iter()
            .filter(|(_, owner)| *owner == scope)
            .map(|(key, _)| key.clone())
            .collect();
        let mut dropped = 0;
        for key in &keys {
            // A build in flight keeps its slot: dropping it would let the next
            // request start a second engine query for the same index. Its
            // result predates this eviction, so it is marked stale and dropped
            // when it completes.
            if matches!(map.get(key), Some(Slot::Building(_))) {
                self.stale
                    .lock()
                    .expect("boundary index stale set poisoned")
                    .insert(key.clone());
                continue;
            }
            scopes.remove(key);
            map.remove(key);
            dropped += 1;
        }
        dropped
    }

    fn next_seq(&self) -> u64 {
        self.next_seq.fetch_add(1, Ordering::Relaxed)
    }

    /// Claim the build, or report that someone else already has it. An expired
    /// failure is treated as absent so the next request retries it.
    fn begin(&self, cache_key: &str) -> Begin {
        let mut map = self.inner.lock().expect("boundary index cache poisoned");
        let now = Instant::now();
        let decision = match map.get(cache_key) {
            Some(Slot::Ready { index, .. }) => Begin::Ready(Arc::clone(index)),
            Some(Slot::Building(progress)) => Begin::Building(Arc::clone(progress)),
            Some(Slot::Failed {
                message, retry_at, ..
            }) if now < *retry_at => Begin::Failed(message.clone()),
            _ => Begin::Started(Arc::new(AtomicU8::new(0))),
        };
        if let Begin::Started(progress) = &decision {
            self.stale
                .lock()
                .expect("boundary index stale set poisoned")
                .remove(cache_key);
            map.insert(cache_key.to_string(), Slot::Building(Arc::clone(progress)));
        }
        decision
    }

    fn complete(
        &self,
        cache_key: &str,
        build: &Arc<AtomicU8>,
        result: Result<BoundaryIndex, String>,
    ) {
        let mut map = self.inner.lock().expect("boundary index cache poisoned");
        // Evicted (refresh) or replaced while building: drop the result.
        if !matches!(map.get(cache_key), Some(Slot::Building(p)) if Arc::ptr_eq(p, build)) {
            return;
        }
        // Invalidated by a refresh while it ran: free the slot, cache nothing.
        if self
            .stale
            .lock()
            .expect("boundary index stale set poisoned")
            .remove(cache_key)
        {
            map.remove(cache_key);
            self.scopes
                .lock()
                .expect("boundary index scopes poisoned")
                .remove(cache_key);
            return;
        }
        let slot = match result {
            Ok(index) => Slot::Ready {
                index: Arc::new(index),
                seq: self.next_seq(),
            },
            Err(message) => Slot::Failed {
                message,
                retry_at: Instant::now() + self.limits.failed_backoff,
                seq: self.next_seq(),
            },
        };
        map.insert(cache_key.to_string(), slot);
        self.enforce_capacity(&mut map);
    }

    /// Evict the oldest completed entries when the cache is over its cap. A
    /// building entry is never evicted (its task would have nowhere to write).
    ///
    /// If the cap is full of `Building` slots, the just-completed `Ready` entry
    /// is the only candidate and is evicted immediately: the result is lost and
    /// callers keep observing `Building` for that key.
    fn enforce_capacity(&self, map: &mut HashMap<String, Slot>) {
        while map.len() > self.limits.max_entries {
            let victim = map
                .iter()
                .filter_map(|(key, slot)| match slot {
                    Slot::Ready { seq, .. } | Slot::Failed { seq, .. } => Some((key.clone(), *seq)),
                    Slot::Building(_) => None,
                })
                .min_by_key(|(_, seq)| *seq)
                .map(|(key, _)| key);
            match victim {
                Some(key) => {
                    map.remove(&key);
                    self.scopes
                        .lock()
                        .expect("boundary index scopes poisoned")
                        .remove(&key);
                }
                None => break,
            }
        }
    }
}

/// Ensure the boundary index for `cache_key` is built, waiting at most `budget`.
///
/// Starts the build when the caller is the first to ask; otherwise waits on the
/// build already in progress. A build that outlives `budget` keeps running, so
/// a later request can serve from the cache; one that panics or outlives the
/// cache's build deadline is marked failed.
pub async fn ensure_boundary_index(
    cache: Arc<BoundaryIndexCache>,
    fetcher: Arc<dyn BoundaryFetcher>,
    cache_key: String,
    boundary_sql: String,
    params: Vec<Param>,
    budget: Duration,
) -> Result<BuildOutcome, String> {
    let progress = match cache.begin(&cache_key) {
        Begin::Ready(index) => return Ok(BuildOutcome::Ready(index)),
        Begin::Failed(message) => return Err(message),
        Begin::Building(progress) => progress,
        Begin::Started(progress) => {
            let cache = Arc::clone(&cache);
            let key = cache_key.clone();
            let build_progress = Arc::clone(&progress);
            let slot = Arc::clone(&progress);
            tokio::spawn(async move {
                let deadline = cache.limits.build_deadline;
                let mut build = tokio::spawn(async move {
                    fetcher
                        .fetch_boundaries(&boundary_sql, &params, &build_progress)
                        .await
                });
                let result = match tokio::time::timeout(deadline, &mut build).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(join)) => Err(format!("boundary index build failed: {join}")),
                    Err(_) => {
                        build.abort();
                        Err("boundary index build timed out".to_string())
                    }
                };
                cache.complete(&key, &slot, result);
            });
            progress
        }
    };

    let deadline = Instant::now() + budget;
    loop {
        match cache.status(&cache_key) {
            CacheStatus::Ready(index) => return Ok(BuildOutcome::Ready(index)),
            CacheStatus::Failed(message) => return Err(message),
            CacheStatus::Missing | CacheStatus::Building { .. } => {}
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(BuildOutcome::Building {
                progress: percent(&progress),
            });
        }
        sleep((deadline - now).min(POLL_INTERVAL)).await;
    }
}

/// The columns a window's ORDER BY must end with for a stable keyset (spec
/// S1-7): the declared unique key, otherwise every column.
pub fn tie_breaker(declared_key: &[String], all_columns: &[String]) -> Vec<String> {
    if declared_key.is_empty() {
        all_columns.to_vec()
    } else {
        declared_key.to_vec()
    }
}

/// Build the total sort order: requested sort columns (deduplicated, in
/// document order) followed by the tie-breaker columns still missing.
///
/// A declared key that can hold NULL is not a unique key, so it is treated as a
/// non-key: it stays in the sort order but NULL-safely (`nullable = true`) and
/// every column is appended as a tie-breaker, otherwise rows sharing a NULL key
/// could be skipped across windows.
///
/// `unorderable` columns (map, json, array, …) never join the tie-breaker and
/// cannot be sorted by; ties that leave are handled by the index's dup offsets.
///
/// An unknown or unorderable sort column is a 400 `invalid_input` naming
/// `sort[i].column`; a source with nothing orderable left is a 400 on `sort`.
pub fn sort_keys(
    sort: &[SortSpec],
    declared_key: &[String],
    nullable_key_columns: &[String],
    all_columns: &[String],
    unorderable: &[String],
) -> Result<Vec<SortKey>, ValidationError> {
    let unorderable_set: HashSet<&str> = unorderable.iter().map(String::as_str).collect();
    let known: HashSet<&str> = all_columns.iter().map(String::as_str).collect();
    let declared: HashSet<&str> = declared_key.iter().map(String::as_str).collect();
    let nullable_keys: HashSet<&str> = nullable_key_columns.iter().map(String::as_str).collect();
    let declared_is_unique = !declared_key.is_empty()
        && !declared_key
            .iter()
            .any(|column| nullable_keys.contains(column.as_str()));
    let nullable = |column: &str| !(declared.contains(column) && !nullable_keys.contains(column));

    let mut keys = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, spec) in sort.iter().enumerate() {
        if !known.contains(spec.column.as_str()) {
            return Err(ValidationError::new(
                format!("sort[{index}].column"),
                format!("unknown column {:?}", spec.column),
            ));
        }
        if unorderable_set.contains(spec.column.as_str()) {
            return Err(ValidationError::new(
                format!("sort[{index}].column"),
                format!(
                    "column {:?} cannot be sorted: its type has no order",
                    spec.column
                ),
            ));
        }
        if seen.insert(spec.column.clone()) {
            keys.push(SortKey {
                column: spec.column.clone(),
                desc: spec.dir == SortDir::Desc,
                nullable: nullable(&spec.column),
            });
        }
    }
    let tie = if declared_is_unique {
        declared_key.to_vec()
    } else {
        all_columns.to_vec()
    };
    for column in tie {
        if unorderable_set.contains(column.as_str()) {
            continue;
        }
        if seen.insert(column.clone()) {
            keys.push(SortKey {
                nullable: nullable(&column),
                column,
                desc: false,
            });
        }
    }
    if keys.is_empty() {
        return Err(ValidationError::new(
            "sort",
            "this source has no column with an orderable type, so a window past the first screen cannot be ordered",
        ));
    }
    Ok(keys)
}

/// `names` with the likely key columns first: the tie-breaker order of every read of a tab.
pub fn likely_keys_first(columns: &[EngineColumn], names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = key_candidates(columns)
        .into_iter()
        .filter(|c| names.contains(c))
        .collect();
    for name in names {
        if !out.contains(name) {
            out.push(name.clone());
        }
    }
    out
}

/// The one order the rows of a tab have: its sort, the likely key columns, every other column.
///
/// A proven unique `key` only cuts the list short after itself; it never changes the order. So a
/// read that did not wait for the key probe (the first screen), one whose probe failed and one
/// on another replica all put the same rows at the same place.
pub fn total_order(
    sort: &[SortSpec],
    key: Option<&str>,
    columns: &[EngineColumn],
    names: &[String],
    unorderable: &[String],
) -> Result<Vec<SortKey>, ValidationError> {
    let mut keys = sort_keys(
        sort,
        &[],
        &[],
        &likely_keys_first(columns, names),
        unorderable,
    )?;
    if let Some(at) = key.and_then(|key| keys.iter().position(|k| k.column == key)) {
        keys[at].nullable = false;
        let sorted = keys
            .iter()
            .take_while(|k| sort.iter().any(|s| s.column == k.column))
            .count();
        keys.truncate(sorted.max(at + 1));
    }
    Ok(keys)
}

fn percent(progress: &AtomicU8) -> f32 {
    f32::from(progress.load(Ordering::Relaxed).min(100)) / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sort(column: &str, dir: SortDir) -> SortSpec {
        SortSpec {
            column: column.to_string(),
            dir,
        }
    }

    fn filter(column: &str) -> FilterSpec {
        FilterSpec {
            column: column.to_string(),
            op: crate::dto::FilterOp::Eq,
            values: Some(vec!["x".to_string()]),
        }
    }

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn base_key() -> BoundaryIndexKey {
        BoundaryIndexKey {
            workspace_id: Uuid::from_u128(8),
            database_id: Uuid::from_u128(9),
            workbook_id: Uuid::from_u128(1),
            tab: "t1".to_string(),
            source_sql: "iceberg.sales.orders".to_string(),
            sort: vec![sort("shipdate", SortDir::Desc)],
            filters: vec![filter("status")],
            viewer: Uuid::from_u128(2),
            policy: PolicyFingerprint::Evaluator("policy-a".to_string()),
            snapshot_ids: vec![10, 20],
            order: vec!["shipdate".to_string(), "id".to_string()],
            calc: String::new(),
        }
    }

    #[test]
    fn policy_fallback_buckets_by_ten_minutes() {
        let t0 = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let same = t0 + chrono::Duration::seconds(POLICY_TTL_SECS - 1);
        let later = t0 + chrono::Duration::seconds(POLICY_TTL_SECS);
        assert_eq!(
            PolicyFingerprint::fallback(t0),
            PolicyFingerprint::fallback(same)
        );
        assert_ne!(
            PolicyFingerprint::fallback(t0),
            PolicyFingerprint::fallback(later)
        );
    }

    #[test]
    fn cache_key_changes_when_any_input_changes() {
        let base = base_key();
        let base_key = base.cache_key();
        assert_eq!(base_key.len(), 64, "sha256 hex");

        let mut k = base.clone();
        k.workbook_id = Uuid::from_u128(3);
        assert_ne!(base_key, k.cache_key(), "workbook");

        let mut k = base.clone();
        k.tab = "t2".to_string();
        assert_ne!(base_key, k.cache_key(), "tab");

        let mut k = base.clone();
        k.source_sql = "iceberg.sales.orders_v2".to_string();
        assert_ne!(base_key, k.cache_key(), "source");

        let mut k = base.clone();
        k.sort = vec![sort("shipdate", SortDir::Asc)];
        assert_ne!(base_key, k.cache_key(), "sort direction");

        let mut k = base.clone();
        k.filters = vec![filter("region")];
        assert_ne!(base_key, k.cache_key(), "filters");

        let mut k = base.clone();
        k.viewer = Uuid::from_u128(4);
        assert_ne!(base_key, k.cache_key(), "viewer");

        let mut k = base.clone();
        k.policy = PolicyFingerprint::Evaluator("policy-b".to_string());
        assert_ne!(base_key, k.cache_key(), "policy fingerprint");

        let mut k = base.clone();
        k.snapshot_ids = vec![10, 21];
        assert_ne!(base_key, k.cache_key(), "snapshots");
    }

    #[test]
    fn tie_breaker_prefers_the_declared_key() {
        let declared = names(&["id"]);
        let all = names(&["id", "a", "b"]);
        assert_eq!(tie_breaker(&declared, &all), declared);
    }

    #[test]
    fn keyless_source_uses_all_columns_as_tie_breaker() {
        let all = names(&["a", "b", "c"]);
        assert_eq!(tie_breaker(&[], &all), all);
    }

    #[test]
    fn sort_keys_append_the_tie_breaker_without_duplicates() {
        let all = names(&["shipdate", "id", "note"]);
        let declared = names(&["id"]);
        let keys = sort_keys(
            &[sort("shipdate", SortDir::Desc)],
            &declared,
            &[],
            &all,
            &[],
        )
        .unwrap();
        assert_eq!(
            keys,
            vec![
                SortKey {
                    column: "shipdate".into(),
                    desc: true,
                    nullable: true
                },
                SortKey {
                    column: "id".into(),
                    desc: false,
                    nullable: false
                },
            ]
        );
    }

    #[test]
    fn sort_keys_keyless_appends_every_missing_column() {
        let all = names(&["a", "b", "c"]);
        let keys = sort_keys(&[sort("b", SortDir::Asc)], &[], &[], &all, &[]).unwrap();
        let columns: Vec<&str> = keys.iter().map(|k| k.column.as_str()).collect();
        assert_eq!(columns, vec!["b", "a", "c"]);
        assert!(keys.iter().all(|k| k.nullable));
    }

    #[test]
    fn sort_keys_reject_an_unknown_column_as_invalid_input() {
        let all = names(&["a"]);
        let err = sort_keys(&[sort("nope", SortDir::Asc)], &[], &[], &all, &[]).unwrap_err();
        assert_eq!(err.field, "sort[0].column");
        assert_eq!(err.code(), "invalid_input");
    }

    #[test]
    fn sort_keys_leave_unorderable_columns_out_of_the_tie_breaker() {
        let all = names(&["id", "m", "note"]);
        let keys = sort_keys(&[], &[], &[], &all, &names(&["m"])).unwrap();
        let columns: Vec<&str> = keys.iter().map(|k| k.column.as_str()).collect();
        assert_eq!(columns, vec!["id", "note"]);
    }

    #[test]
    fn sorting_by_an_unorderable_column_is_invalid_input_naming_it() {
        let all = names(&["id", "m"]);
        let err =
            sort_keys(&[sort("m", SortDir::Asc)], &[], &[], &all, &names(&["m"])).unwrap_err();
        assert_eq!(err.field, "sort[0].column");
        assert_eq!(err.code(), "invalid_input");
    }

    #[test]
    fn a_source_with_nothing_orderable_is_invalid_input() {
        let all = names(&["m", "j"]);
        let err = sort_keys(&[], &[], &[], &all, &all).unwrap_err();
        assert_eq!(err.field, "sort");
        assert_eq!(err.code(), "invalid_input");
    }

    #[test]
    fn the_index_key_changes_with_the_database_and_the_workspace() {
        let base = base_key().cache_key();
        let mut other_db = base_key();
        other_db.database_id = Uuid::from_u128(77);
        assert_ne!(other_db.cache_key(), base);
        let mut other_ws = base_key();
        other_ws.workspace_id = Uuid::from_u128(78);
        assert_ne!(other_ws.cache_key(), base);
    }

    #[test]
    fn nullable_declared_key_is_null_safe_and_adds_all_tie_breakers() {
        let all = names(&["id", "a", "b"]);
        let declared = names(&["id"]);
        let keys = sort_keys(&[], &declared, &declared, &all, &[]).unwrap();
        let columns: Vec<&str> = keys.iter().map(|k| k.column.as_str()).collect();
        assert_eq!(columns, vec!["id", "a", "b"]);
        assert!(
            keys[0].nullable,
            "a nullable declared key must use NULL-safe seek"
        );
    }

    fn columns(names: &[(&str, &str)]) -> Vec<EngineColumn> {
        names
            .iter()
            .map(|(name, ty)| EngineColumn {
                name: (*name).into(),
                ty: (*ty).into(),
            })
            .collect()
    }

    /// The first screen does not wait for the key probe and a probe can fail: neither may move
    /// a row, so a proven key only shortens the order.
    #[test]
    fn a_proven_key_shortens_the_order_and_never_changes_it() {
        let cols = columns(&[
            ("note", "varchar"),
            ("cust_id", "bigint"),
            ("order_id", "bigint"),
            ("m", "json"),
        ]);
        let all = names(&["note", "cust_id", "order_id", "m"]);
        let order = |sort: &[SortSpec], key| {
            total_order(sort, key, &cols, &all, &names(&["m"]))
                .unwrap()
                .into_iter()
                .map(|k| (k.column, k.desc))
                .collect::<Vec<_>>()
        };
        for sort in [vec![], vec![sort("note", SortDir::Desc)]] {
            let unproven = order(&sort, None);
            assert_eq!(unproven.len(), 3);
            for (key, len) in [("cust_id", 1), ("order_id", 2)] {
                let proven = order(&sort, Some(key));
                assert_eq!(proven.len(), sort.len() + len, "{key}");
                assert_eq!(proven[..], unproven[..proven.len()], "{key}");
            }
        }
        assert_eq!(order(&[], None)[0].0, "cust_id");
    }

    #[test]
    fn only_the_proven_key_is_read_as_never_null() {
        let cols = columns(&[("a_id", "bigint"), ("b_id", "bigint"), ("n", "bigint")]);
        let all = names(&["a_id", "b_id", "n"]);
        let keys = total_order(&[], Some("b_id"), &cols, &all, &[]).unwrap();
        let nullable: Vec<bool> = keys.iter().map(|k| k.nullable).collect();
        assert_eq!(nullable, vec![true, false]);
        assert!(total_order(&[], None, &cols, &all, &[])
            .unwrap()
            .iter()
            .all(|k| k.nullable));
    }

    #[test]
    fn a_proven_key_inside_the_sort_keeps_the_whole_sort() {
        let cols = columns(&[("a_id", "bigint"), ("n", "bigint")]);
        let by = [sort("a_id", SortDir::Desc), sort("n", SortDir::Asc)];
        let keys = total_order(&by, Some("a_id"), &cols, &names(&["a_id", "n"]), &[]).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys[0].desc && !keys[0].nullable);
    }

    struct FastFetcher;

    #[async_trait::async_trait]
    impl BoundaryFetcher for FastFetcher {
        async fn fetch_boundaries(
            &self,
            _sql: &str,
            _params: &[Param],
            progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            progress.store(100, Ordering::SeqCst);
            Ok(BoundaryIndex::new(
                vec![vec![Literal::Int(1)], vec![Literal::Int(2)]],
                vec![0, 0],
                2,
                10_000,
            ))
        }
    }

    struct SlowFetcher {
        release: tokio::sync::Notify,
        fetches: std::sync::atomic::AtomicU32,
    }

    impl SlowFetcher {
        fn new() -> Self {
            Self {
                release: tokio::sync::Notify::new(),
                fetches: std::sync::atomic::AtomicU32::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl BoundaryFetcher for SlowFetcher {
        async fn fetch_boundaries(
            &self,
            _sql: &str,
            _params: &[Param],
            progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            progress.store(40, Ordering::SeqCst);
            self.release.notified().await;
            Ok(BoundaryIndex::new(
                vec![vec![Literal::Int(9)]],
                vec![0],
                1,
                10_000,
            ))
        }
    }

    #[derive(Default)]
    struct RecordingFetcher {
        seen: Mutex<Vec<(String, Vec<Param>)>>,
    }

    #[async_trait::async_trait]
    impl BoundaryFetcher for RecordingFetcher {
        async fn fetch_boundaries(
            &self,
            sql: &str,
            params: &[Param],
            _progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            self.seen
                .lock()
                .unwrap()
                .push((sql.to_string(), params.to_vec()));
            Ok(BoundaryIndex::new(
                Vec::new(),
                Vec::new(),
                params.len() as u64,
                10_000,
            ))
        }
    }

    struct PanicFetcher {
        fetches: std::sync::atomic::AtomicU32,
    }

    #[async_trait::async_trait]
    impl BoundaryFetcher for PanicFetcher {
        async fn fetch_boundaries(
            &self,
            _sql: &str,
            _params: &[Param],
            _progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            panic!("boom");
        }
    }

    struct HungFetcher;

    #[async_trait::async_trait]
    impl BoundaryFetcher for HungFetcher {
        async fn fetch_boundaries(
            &self,
            _sql: &str,
            _params: &[Param],
            _progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            std::future::pending::<()>().await;
            unreachable!("pending never resolves")
        }
    }

    #[tokio::test]
    async fn a_fast_build_returns_ready() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let outcome = ensure_boundary_index(
            cache.clone(),
            Arc::new(FastFetcher),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        assert!(matches!(outcome, BuildOutcome::Ready(_)));
        assert!(cache.status("k").is_ready());
    }

    #[tokio::test]
    async fn passes_filter_params_and_counts_the_filtered_rows() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let fetcher = Arc::new(RecordingFetcher::default());
        let params = vec![Param::Str("R".into()), Param::Str("A".into())];
        let outcome = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql WHERE (\"status\" IN (?, ?))".to_string(),
            params.clone(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        match outcome {
            BuildOutcome::Ready(index) => assert_eq!(index.total, 2, "total follows the filter"),
            other => panic!("expected Ready, got {other:?}"),
        }
        let seen = fetcher.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].0.contains("?"));
        assert_eq!(seen[0].1, params, "filter params reach the fetcher");
    }

    #[tokio::test(start_paused = true)]
    async fn a_build_past_the_budget_answers_202_but_keeps_going() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let fetcher = Arc::new(SlowFetcher::new());
        let outcome = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        match outcome {
            BuildOutcome::Building { progress } => {
                assert!((progress - 0.4).abs() < 1e-6, "progress was {progress}");
            }
            other => panic!("expected Building, got {other:?}"),
        }
        // The build was not cancelled by the budget; releasing it fills the cache.
        fetcher.release.notify_one();
        for _ in 0..50 {
            if cache.status("k").is_ready() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(cache.status("k").is_ready());
    }

    fn scope(viewer: u128, tab: &str) -> IndexScope {
        IndexScope {
            workbook_id: Uuid::from_u128(1),
            tab: tab.to_string(),
            viewer: Uuid::from_u128(viewer),
        }
    }

    async fn build_ready(cache: &Arc<BoundaryIndexCache>, key: &str, owner: IndexScope) {
        cache.tag(key, owner);
        let outcome = ensure_boundary_index(
            cache.clone(),
            Arc::new(FastFetcher),
            key.to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        assert!(matches!(outcome, BuildOutcome::Ready(_)));
    }

    #[test]
    fn key_scope_is_workbook_tab_and_viewer() {
        let key = base_key();
        assert_eq!(
            key.scope(),
            IndexScope {
                workbook_id: key.workbook_id,
                tab: key.tab.clone(),
                viewer: key.viewer,
            }
        );
    }

    #[tokio::test]
    async fn evict_scope_drops_only_that_viewers_tab() {
        let cache = Arc::new(BoundaryIndexCache::new());
        // Two pins of the same tab for viewer 2, one other viewer, one other tab.
        build_ready(&cache, "a1", scope(2, "t1")).await;
        build_ready(&cache, "a2", scope(2, "t1")).await;
        build_ready(&cache, "b", scope(3, "t1")).await;
        build_ready(&cache, "c", scope(2, "t2")).await;
        assert_eq!(cache.evict_scope(&scope(2, "t1")), 2);
        assert_eq!(cache.status("a1"), CacheStatus::Missing);
        assert_eq!(cache.status("a2"), CacheStatus::Missing);
        assert!(
            cache.status("b").is_ready(),
            "another viewer keeps its index"
        );
        assert!(cache.status("c").is_ready(), "another tab keeps its index");
        assert_eq!(cache.evict_scope(&scope(2, "t1")), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_running_build_survives_a_scope_eviction_but_never_lands_in_the_cache() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let fetcher = Arc::new(SlowFetcher::new());
        cache.tag("k", scope(2, "t1"));
        let outcome = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        assert!(matches!(outcome, BuildOutcome::Building { .. }));
        // Refresh keeps the slot: a second request joins this build instead of
        // starting a twin engine query ...
        assert_eq!(cache.evict_scope(&scope(2, "t1")), 0);
        assert!(matches!(cache.status("k"), CacheStatus::Building { .. }));
        fetcher.release.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // ... but its result predates the refresh, so it is dropped, not cached.
        assert_eq!(cache.status("k"), CacheStatus::Missing);
        assert_eq!(cache.entry_count(), 0);
        assert_eq!(cache.evict_scope(&scope(2, "t1")), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_build_started_after_an_eviction_is_cached_normally() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let fetcher = Arc::new(SlowFetcher::new());
        cache.tag("k", scope(2, "t1"));
        let _ = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        cache.evict_scope(&scope(2, "t1"));
        fetcher.release.notify_one();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(cache.status("k"), CacheStatus::Missing);
        // The next request starts a fresh build whose result is kept.
        build_ready(&cache, "k", scope(2, "t1")).await;
        assert!(cache.status("k").is_ready());
    }

    #[test]
    fn evict_also_forgets_the_scope_tag() {
        let cache = BoundaryIndexCache::new();
        cache.tag("k", scope(2, "t1"));
        cache.evict("k");
        assert_eq!(cache.evict_scope(&scope(2, "t1")), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_requests_share_one_build() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let fetcher = Arc::new(SlowFetcher::new());
        let first = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        );
        let second = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        );
        let (a, b) = tokio::join!(first, second);
        assert!(matches!(a.unwrap(), BuildOutcome::Building { .. }));
        assert!(matches!(b.unwrap(), BuildOutcome::Building { .. }));
        assert_eq!(fetcher.fetches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicked_build_marks_failed_and_retries_after_backoff() {
        let cache = Arc::new(BoundaryIndexCache::with_limits(CacheLimits {
            max_entries: 8,
            failed_backoff: Duration::from_secs(1),
            build_deadline: Duration::from_secs(60),
        }));
        let fetcher = Arc::new(PanicFetcher {
            fetches: std::sync::atomic::AtomicU32::new(0),
        });
        let first = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await;
        assert!(first.is_err(), "a panicked build must not report ready");
        assert!(matches!(cache.status("k"), CacheStatus::Failed(_)));

        tokio::time::sleep(Duration::from_secs(2)).await;
        let second = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await;
        assert!(second.is_err());
        assert_eq!(
            fetcher.fetches.load(Ordering::SeqCst),
            2,
            "the failure is retried after the backoff"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_build_hits_the_build_deadline_and_fails() {
        let cache = Arc::new(BoundaryIndexCache::with_limits(CacheLimits {
            max_entries: 8,
            failed_backoff: Duration::from_secs(60),
            build_deadline: Duration::from_millis(50),
        }));
        let outcome = ensure_boundary_index(
            cache.clone(),
            Arc::new(HungFetcher),
            "k".to_string(),
            "sql".to_string(),
            Vec::new(),
            Duration::from_millis(10),
        )
        .await
        .unwrap();
        assert!(matches!(outcome, BuildOutcome::Building { .. }));

        tokio::time::sleep(Duration::from_millis(100)).await;
        for _ in 0..50 {
            if matches!(cache.status("k"), CacheStatus::Failed(_)) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            matches!(cache.status("k"), CacheStatus::Failed(_)),
            "a build past the deadline must not stay Building forever"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_cache_is_bounded() {
        let cache = Arc::new(BoundaryIndexCache::with_limits(CacheLimits {
            max_entries: 2,
            ..CacheLimits::default()
        }));
        for key in ["a", "b", "c"] {
            let outcome = ensure_boundary_index(
                cache.clone(),
                Arc::new(FastFetcher),
                key.to_string(),
                "sql".to_string(),
                Vec::new(),
                BUILD_BUDGET,
            )
            .await
            .unwrap();
            assert!(matches!(outcome, BuildOutcome::Ready(_)));
        }
        assert_eq!(cache.entry_count(), 2, "oldest entry is evicted");
    }

    struct EmptyFetcher;

    #[async_trait::async_trait]
    impl BoundaryFetcher for EmptyFetcher {
        async fn fetch_boundaries(
            &self,
            _sql: &str,
            _params: &[Param],
            _progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            // The engine returned no rows: an empty filtered set.
            Ok(BoundaryIndex::new(Vec::new(), Vec::new(), 0, BOUNDARY_STEP))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_filtered_set_is_a_ready_index_with_total_zero() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let outcome = ensure_boundary_index(
            cache.clone(),
            Arc::new(EmptyFetcher),
            "empty".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        let BuildOutcome::Ready(index) = outcome else {
            panic!("an empty set is a finished build, not a pending one");
        };
        assert_eq!(index.total, 0);
        assert!(index.keys.is_empty());
        assert!(cache.status("empty").is_ready(), "and it is cached");
    }

    #[tokio::test(start_paused = true)]
    async fn capacity_never_evicts_a_building_slot_and_no_duplicate_build_starts() {
        let cache = Arc::new(BoundaryIndexCache::with_limits(CacheLimits {
            max_entries: 1,
            ..CacheLimits::default()
        }));
        let slow = Arc::new(SlowFetcher::new());
        let first = ensure_boundary_index(
            cache.clone(),
            slow.clone(),
            "slow".to_string(),
            "sql".to_string(),
            Vec::new(),
            Duration::from_millis(10),
        )
        .await
        .unwrap();
        assert!(matches!(first, BuildOutcome::Building { .. }));

        // Another key completes: the cache is now over its cap of 1.
        let done = ensure_boundary_index(
            cache.clone(),
            Arc::new(FastFetcher),
            "fast".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        // Cap 1 with a Building slot: the only evictable entry is the one that
        // just completed, so it goes and the Building slot stays.
        assert!(matches!(done, BuildOutcome::Building { .. }));
        assert_eq!(cache.entry_count(), 1);

        assert!(
            matches!(cache.status("slow"), CacheStatus::Building { .. }),
            "the Building slot survives capacity enforcement"
        );
        let again = ensure_boundary_index(
            cache.clone(),
            slow.clone(),
            "slow".to_string(),
            "sql".to_string(),
            Vec::new(),
            Duration::from_millis(10),
        )
        .await
        .unwrap();
        assert!(matches!(again, BuildOutcome::Building { .. }));
        assert_eq!(
            slow.fetches.load(Ordering::SeqCst),
            1,
            "no duplicate build for a key that is still building"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn evict_drops_ready_and_failed_but_keeps_a_building_slot() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let slow = Arc::new(SlowFetcher::new());
        ensure_boundary_index(
            cache.clone(),
            slow.clone(),
            "slow".to_string(),
            "sql".to_string(),
            Vec::new(),
            Duration::from_millis(10),
        )
        .await
        .unwrap();
        ensure_boundary_index(
            cache.clone(),
            Arc::new(FastFetcher),
            "fast".to_string(),
            "sql".to_string(),
            Vec::new(),
            BUILD_BUDGET,
        )
        .await
        .unwrap();

        cache.evict("fast");
        assert!(matches!(cache.status("fast"), CacheStatus::Missing));
        cache.evict("slow");
        assert!(
            matches!(cache.status("slow"), CacheStatus::Building { .. }),
            "evict must not orphan a running build's slot"
        );
        assert_eq!(cache.entry_count(), 1);
    }
}
