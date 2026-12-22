//! Boundary index: the sorted-key cache that makes a jump past the first screen
//! a bounded seek instead of a full scan (spec §6, decision S1-5/S1-6).
//!
//! The cache is keyed by everything that changes where a row sits for a viewer:
//! the tab's source, the sort order, the filters, the viewer principal, the
//! policy fingerprint and the pinned Iceberg snapshot ids. Any change yields a
//! new key, so a stale index can only be served when *none* of those moved.
//!
//! A build that passes [`BUILD_BUDGET`] lets the request answer `202
//! {building, progress}` (decision S1-6) while the build keeps running: the task
//! that started the build owns it, and the budget only bounds the wait.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::time::{sleep, Instant};
use uuid::Uuid;

use crate::dto::{FilterSpec, SortDir, SortSpec, ValidationError};
use crate::seek::{Literal, SortKey};

/// Boundary entries are every this-many-th sort key (spec S1-5).
pub const BOUNDARY_STEP: u64 = 10_000;

/// A window request waits this long for a cold index before answering `202`.
pub const BUILD_BUDGET: Duration = Duration::from_secs(3);

/// The per-viewer policy-fingerprint fallback window (spec §9).
pub const POLICY_TTL_SECS: i64 = 600;

const POLL_INTERVAL: Duration = Duration::from_millis(25);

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
    pub workbook_id: Uuid,
    pub tab: String,
    /// The `FROM …` source (pinned form included).
    pub source_sql: String,
    pub sort: Vec<SortSpec>,
    pub filters: Vec<FilterSpec>,
    pub viewer: Uuid,
    pub policy: PolicyFingerprint,
    pub snapshot_ids: Vec<i64>,
}

impl BoundaryIndexKey {
    /// SHA-256 hex of the canonical JSON of every input. Change any input and
    /// the key changes.
    pub fn cache_key(&self) -> String {
        let canonical = serde_json::to_vec(self).expect("boundary index key serialises");
        hex::encode(Sha256::digest(canonical))
    }
}

/// One built boundary index: the sort-key values every [`BOUNDARY_STEP`] rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundaryIndex {
    pub keys: Vec<Vec<Literal>>,
    pub total: u64,
    pub step: u64,
}

impl BoundaryIndex {
    pub fn new(keys: Vec<Vec<Literal>>, total: u64, step: u64) -> Self {
        Self { keys, total, step }
    }
}

/// Fetches boundary entries from the engine for a tab's source and sort order.
#[async_trait::async_trait]
pub trait BoundaryFetcher: Send + Sync {
    /// Run `sql`, reporting 0..=100 into `progress`, and return the entries.
    async fn fetch_boundaries(
        &self,
        sql: &str,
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
    Ready(Arc<BoundaryIndex>),
    Failed(String),
}

/// In-memory boundary-index cache, keyed by [`BoundaryIndexKey::cache_key`].
#[derive(Default)]
pub struct BoundaryIndexCache {
    inner: Mutex<HashMap<String, Slot>>,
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

    pub fn status(&self, cache_key: &str) -> CacheStatus {
        let map = self.inner.lock().expect("boundary index cache poisoned");
        match map.get(cache_key) {
            None => CacheStatus::Missing,
            Some(Slot::Building(progress)) => CacheStatus::Building {
                progress: percent(progress),
            },
            Some(Slot::Ready(index)) => CacheStatus::Ready(Arc::clone(index)),
            Some(Slot::Failed(message)) => CacheStatus::Failed(message.clone()),
        }
    }

    /// Drop a cached entry (e.g. on refresh).
    pub fn evict(&self, cache_key: &str) {
        self.inner
            .lock()
            .expect("boundary index cache poisoned")
            .remove(cache_key);
    }

    /// Claim the build, or report that someone else already has it.
    fn begin(&self, cache_key: &str) -> Begin {
        let mut map = self.inner.lock().expect("boundary index cache poisoned");
        match map.get(cache_key) {
            Some(Slot::Ready(index)) => Begin::Ready(Arc::clone(index)),
            Some(Slot::Building(progress)) => Begin::Building(Arc::clone(progress)),
            Some(Slot::Failed(message)) => Begin::Failed(message.clone()),
            None => {
                let progress = Arc::new(AtomicU8::new(0));
                map.insert(cache_key.to_string(), Slot::Building(Arc::clone(&progress)));
                Begin::Started(progress)
            }
        }
    }

    fn complete(&self, cache_key: &str, result: Result<BoundaryIndex, String>) {
        let mut map = self.inner.lock().expect("boundary index cache poisoned");
        let slot = match result {
            Ok(index) => Slot::Ready(Arc::new(index)),
            Err(message) => Slot::Failed(message),
        };
        map.insert(cache_key.to_string(), slot);
    }
}

/// Ensure the boundary index for `cache_key` is built, waiting at most `budget`.
///
/// Starts the build when the caller is the first to ask; otherwise waits on the
/// build already in progress. A build that outlives `budget` keeps running, so
/// a later request can serve from the cache.
pub async fn ensure_boundary_index(
    cache: Arc<BoundaryIndexCache>,
    fetcher: Arc<dyn BoundaryFetcher>,
    cache_key: String,
    boundary_sql: String,
    budget: Duration,
) -> Result<BuildOutcome, String> {
    let progress = match cache.begin(&cache_key) {
        Begin::Ready(index) => return Ok(BuildOutcome::Ready(index)),
        Begin::Failed(message) => return Err(message),
        Begin::Building(progress) => progress,
        Begin::Started(progress) => {
            let cache = Arc::clone(&cache);
            let fetcher = Arc::clone(&fetcher);
            let key = cache_key.clone();
            let build_progress = Arc::clone(&progress);
            tokio::spawn(async move {
                let result = fetcher
                    .fetch_boundaries(&boundary_sql, &build_progress)
                    .await;
                cache.complete(&key, result);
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
/// An unknown sort column is a 400 `invalid_input` naming `sort[i].column`.
pub fn sort_keys(
    sort: &[SortSpec],
    declared_key: &[String],
    all_columns: &[String],
) -> Result<Vec<SortKey>, ValidationError> {
    let known: HashSet<&str> = all_columns.iter().map(String::as_str).collect();
    let key_columns: HashSet<&str> = declared_key.iter().map(String::as_str).collect();
    let mut keys = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, spec) in sort.iter().enumerate() {
        if !known.contains(spec.column.as_str()) {
            return Err(ValidationError::new(
                format!("sort[{index}].column"),
                format!("unknown column {:?}", spec.column),
            ));
        }
        if seen.insert(spec.column.clone()) {
            keys.push(SortKey {
                column: spec.column.clone(),
                desc: spec.dir == SortDir::Desc,
                nullable: !key_columns.contains(spec.column.as_str()),
            });
        }
    }
    for column in tie_breaker(declared_key, all_columns) {
        if seen.insert(column.clone()) {
            let nullable = !key_columns.contains(column.as_str());
            keys.push(SortKey {
                column,
                desc: false,
                nullable,
            });
        }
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

    fn base_key() -> BoundaryIndexKey {
        BoundaryIndexKey {
            workbook_id: Uuid::from_u128(1),
            tab: "t1".to_string(),
            source_sql: "iceberg.sales.orders".to_string(),
            sort: vec![sort("shipdate", SortDir::Desc)],
            filters: vec![filter("status")],
            viewer: Uuid::from_u128(2),
            policy: PolicyFingerprint::Evaluator("policy-a".to_string()),
            snapshot_ids: vec![10, 20],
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
        let declared = vec!["id".to_string()];
        let all = vec!["id".to_string(), "a".to_string(), "b".to_string()];
        assert_eq!(tie_breaker(&declared, &all), declared);
    }

    #[test]
    fn keyless_source_uses_all_columns_as_tie_breaker() {
        let all = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(tie_breaker(&[], &all), all);
    }

    #[test]
    fn sort_keys_append_the_tie_breaker_without_duplicates() {
        let all = vec!["shipdate".to_string(), "id".to_string(), "note".to_string()];
        let declared = vec!["id".to_string()];
        let keys = sort_keys(&[sort("shipdate", SortDir::Desc)], &declared, &all).unwrap();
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
        let all = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let keys = sort_keys(&[sort("b", SortDir::Asc)], &[], &all).unwrap();
        let columns: Vec<&str> = keys.iter().map(|k| k.column.as_str()).collect();
        assert_eq!(columns, vec!["b", "a", "c"]);
        assert!(keys.iter().all(|k| k.nullable));
    }

    #[test]
    fn sort_keys_reject_an_unknown_column_as_invalid_input() {
        let all = vec!["a".to_string()];
        let err = sort_keys(&[sort("nope", SortDir::Asc)], &[], &all).unwrap_err();
        assert_eq!(err.field, "sort[0].column");
        assert_eq!(err.code(), "invalid_input");
    }

    struct FastFetcher;

    #[async_trait::async_trait]
    impl BoundaryFetcher for FastFetcher {
        async fn fetch_boundaries(
            &self,
            _sql: &str,
            progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            progress.store(100, Ordering::SeqCst);
            Ok(BoundaryIndex::new(
                vec![vec![Literal::Int(1)], vec![Literal::Int(2)]],
                2,
                1,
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
            progress: &AtomicU8,
        ) -> Result<BoundaryIndex, String> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            progress.store(40, Ordering::SeqCst);
            self.release.notified().await;
            Ok(BoundaryIndex::new(vec![vec![Literal::Int(9)]], 1, 1))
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
            BUILD_BUDGET,
        )
        .await
        .unwrap();
        assert!(matches!(outcome, BuildOutcome::Ready(_)));
        assert!(cache.status("k").is_ready());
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

    #[tokio::test(start_paused = true)]
    async fn concurrent_requests_share_one_build() {
        let cache = Arc::new(BoundaryIndexCache::new());
        let fetcher = Arc::new(SlowFetcher::new());
        let first = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            BUILD_BUDGET,
        );
        let second = ensure_boundary_index(
            cache.clone(),
            fetcher.clone(),
            "k".to_string(),
            "sql".to_string(),
            BUILD_BUDGET,
        );
        let (a, b) = tokio::join!(first, second);
        assert!(matches!(a.unwrap(), BuildOutcome::Building { .. }));
        assert!(matches!(b.unwrap(), BuildOutcome::Building { .. }));
        assert_eq!(fetcher.fetches.load(Ordering::SeqCst), 1);
    }
}
