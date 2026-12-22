//! Window service past the first screen: sorted, filtered and deep windows over
//! the boundary index (spec §6, decisions S1-4…S1-7, S1-9, S1-10).
//!
//! The window route hands this module the tab's pinned `FROM` clause and the
//! columns the session describes. It compiles the filters to bound parameters,
//! builds the total sort order, makes sure the viewer's boundary index exists
//! (or reports `202 building`) and turns `offset` into one bounded seek:
//! an exclusive lower boundary from the entry at or before `offset`, an
//! inclusive upper boundary from the entry at or after the window's last row,
//! and an `OFFSET` of less than one [`BOUNDARY_STEP`].
//!
//! Builds are tracked per (workbook, tab, viewer) so `DELETE …/window-build`
//! cancels only the caller's own build. When the build engine names the
//! running query, cancellation also drives the engine through
//! [`crate::cancel::cancel_until_terminal`] (wait out QUEUED, DELETE once
//! RUNNING, max 10 s).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicU8;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_core::{ColumnMeta as EngineColumn, Error, TabularResult, UserId};
use egret_query_api::{Limits, Param, QueryExecPort};
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::{sleep, Instant};
use uuid::Uuid;

use crate::cancel::{cancel_until_terminal, CancelPolicy, QueryControl};
use crate::dto::{ColumnType, SheetTab, ValidationError};
use crate::filters::{self, FilterClause};
use crate::index::{
    ensure_boundary_index, sort_keys, BoundaryFetcher, BoundaryIndex, BoundaryIndexCache,
    BoundaryIndexKey, BuildOutcome, CacheStatus, PolicyFingerprint, BOUNDARY_STEP, BUILD_BUDGET,
};
use crate::seek::{self, Literal, SortKey};
use crate::window;

/// Error text a build records when the engine denied the viewer.
pub const BUILD_FORBIDDEN: &str = "boundary index build: forbidden";
/// Error text a build records when it was cancelled.
pub const BUILD_CANCELLED: &str = "boundary index build cancelled";

/// Engine time allowed for one boundary-index build statement.
const BUILD_TIMEOUT: Duration = Duration::from_secs(300);

/// An engine that can name the query a boundary build runs, so a cancel can
/// reach it. The default production path (plain [`QueryExecPort`]) does not
/// expose query ids; such builds are cancelled by dropping the client.
#[async_trait::async_trait]
pub trait BuildEngine: QueryControl {
    /// Run the boundary statement as `principal` with `params` bound, calling
    /// `started` with the engine query id as soon as it is known.
    #[allow(clippy::too_many_arguments)]
    async fn run_boundary(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
        started: &(dyn Fn(String) + Send + Sync),
    ) -> Result<TabularResult, Error>;
}

/// Running builds: scope (workbook/tab/viewer) → cache key → run.
type RunMap = Arc<Mutex<HashMap<String, HashMap<String, Arc<BuildRun>>>>>;

/// One running build the caller may cancel.
struct BuildRun {
    cancel: watch::Sender<bool>,
    query_id: Mutex<Option<String>>,
}

/// Window-building state shared by every request (cloned into the router state).
#[derive(Clone)]
pub struct WindowService {
    pub cache: Arc<BoundaryIndexCache>,
    /// How long a request waits for a cold index before answering `202`.
    pub build_budget: Duration,
    /// Seconds sent in `Retry-After` with a `202`.
    pub retry_after_secs: u32,
    /// Engine with query ids for cancellable builds; `None` = run through `exec`.
    pub build_engine: Option<Arc<dyn BuildEngine>>,
    pub cancel_policy: CancelPolicy,
    runs: RunMap,
}

impl Default for WindowService {
    fn default() -> Self {
        Self {
            cache: Arc::new(BoundaryIndexCache::default()),
            build_budget: BUILD_BUDGET,
            retry_after_secs: 2,
            build_engine: None,
            cancel_policy: CancelPolicy::default(),
            runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl WindowService {
    /// Wait at most `budget` for a cold index before answering `202`.
    pub fn with_build_budget(mut self, budget: Duration, retry_after_secs: u32) -> Self {
        self.build_budget = budget;
        self.retry_after_secs = retry_after_secs;
        self
    }

    /// Run builds through an engine that names its queries, so a cancel reaches it.
    pub fn with_build_engine(mut self, engine: Arc<dyn BuildEngine>, policy: CancelPolicy) -> Self {
        self.build_engine = Some(engine);
        self.cancel_policy = policy;
        self
    }
}

fn scope_key(workbook: Uuid, tab: &str, viewer: Uuid) -> String {
    format!("{workbook}/{tab}/{viewer}")
}

/// Who asks for the window and over what.
pub struct WindowCall<'a> {
    pub ws: Uuid,
    pub workbook_id: Uuid,
    pub viewer: UserId,
    pub database_id: Uuid,
    /// The pinned `FROM` clause (`src.from_clause(&pins)`).
    pub source_sql: &'a str,
    pub pins: &'a BTreeMap<String, i64>,
    /// Columns described for the session, in source order.
    pub columns: &'a [EngineColumn],
    pub tab: &'a SheetTab,
    pub offset: u64,
    pub limit: u32,
}

/// What the window route answers.
pub enum WindowOutcome {
    Rows {
        result: TabularResult,
        total: Option<u64>,
    },
    Building {
        progress: f32,
    },
}

/// Failures of a deep window, mapped by the route.
#[derive(Debug)]
pub enum DeepError {
    Invalid(ValidationError),
    Forbidden,
    Engine(Error),
    Build(String),
}

impl From<ValidationError> for DeepError {
    fn from(v: ValidationError) -> Self {
        Self::Invalid(v)
    }
}

/// Engine type name → boundary literal for that column.
pub fn literal_for(engine_type: &str, value: &Value) -> Result<Literal, String> {
    if value.is_null() {
        return Ok(Literal::Null);
    }
    let t = engine_type.trim().to_ascii_lowercase();
    let text = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    match window::column_type(&t) {
        ColumnType::N => {
            if t.starts_with("decimal") || t.starts_with("numeric") {
                Ok(Literal::Decimal(text))
            } else if t.starts_with("real") || t.starts_with("double") || t.starts_with("float") {
                Ok(Literal::Double(text))
            } else {
                text.trim()
                    .parse::<i64>()
                    .map(Literal::Int)
                    .map_err(|_| format!("integer key value {text:?} out of range"))
            }
        }
        ColumnType::B => match value {
            Value::Bool(b) => Ok(Literal::Bool(*b)),
            _ => Err(format!("boolean key value {text:?}")),
        },
        ColumnType::D => Ok(Literal::Date(text)),
        ColumnType::Ts => Ok(Literal::Timestamp(text)),
        ColumnType::S => Ok(Literal::Text(text)),
    }
}

/// Lower (exclusive) boundary, upper (inclusive) boundary and in-bucket skip
/// for rows `offset .. offset + limit` over `index`.
///
/// Entry `i` holds the sort key of the row at 0-based ordinal `i * step`. The
/// lower boundary is the last entry strictly before `offset`, so the skip is
/// below one step; the upper boundary is the first entry at or after the
/// window's last row, which bounds the scan from above.
pub fn seek_plan(
    index: &BoundaryIndex,
    offset: u64,
    limit: u32,
) -> (Option<&[Literal]>, Option<&[Literal]>, u64) {
    let step = index.step.max(1);
    let (after, skip) = if offset == 0 || index.keys.is_empty() {
        (None, offset)
    } else {
        let i = ((offset - 1) / step).min(index.keys.len() as u64 - 1);
        (
            Some(index.keys[i as usize].as_slice()),
            offset - i * step - 1,
        )
    };
    let last = offset + u64::from(limit.max(1)) - 1;
    let j = last.div_ceil(step);
    let before = index.keys.get(j as usize).map(Vec::as_slice);
    (after, before, skip)
}

impl WindowService {
    /// Serve a sorted, filtered or deep window.
    pub async fn window(
        &self,
        exec: Arc<dyn QueryExecPort>,
        call: WindowCall<'_>,
    ) -> Result<WindowOutcome, DeepError> {
        let names: Vec<String> = call.columns.iter().map(|c| c.name.clone()).collect();
        let types: HashMap<String, ColumnType> = call
            .columns
            .iter()
            .map(|c| (c.name.clone(), window::column_type(&c.ty)))
            .collect();
        let clause: FilterClause = filters::compile(&call.tab.filters, &types)?;
        let keys: Vec<SortKey> = sort_keys(&call.tab.sort, &[], &[], &names)?;
        let filter_sql = (!clause.is_empty()).then_some(clause.sql.as_str());

        let (after, before, skip, total, index);
        if call.offset < window::FIRST_SCREEN_ROWS {
            // The first screen of a sorted/filtered tab: one top-N, no index.
            index = None;
            after = None;
            before = None;
            skip = call.offset;
            total = None;
        } else {
            let key = BoundaryIndexKey {
                workbook_id: call.workbook_id,
                tab: call.tab.key.clone(),
                source_sql: call.source_sql.to_string(),
                sort: call.tab.sort.clone(),
                filters: call.tab.filters.clone(),
                viewer: call.viewer.0,
                policy: PolicyFingerprint::fallback(chrono::Utc::now()),
                snapshot_ids: call.pins.values().copied().collect(),
            };
            let cache_key = key.cache_key();
            let sql = seek::boundary_index_sql(call.source_sql, &keys, BOUNDARY_STEP, filter_sql)
                .map_err(|e| DeepError::Build(e.to_string()))?;
            let key_types: Vec<String> = keys
                .iter()
                .map(|k| {
                    call.columns
                        .iter()
                        .find(|c| c.name == k.column)
                        .map(|c| c.ty.clone())
                        .unwrap_or_default()
                })
                .collect();
            let fetcher = Arc::new(ExecFetcher {
                exec: Arc::clone(&exec),
                engine: self.build_engine.clone(),
                ws: call.ws,
                database_id: call.database_id,
                viewer: call.viewer,
                key_types,
                runs: Arc::clone(&self.runs),
                scope: scope_key(call.workbook_id, &call.tab.key, call.viewer.0),
                cache_key: cache_key.clone(),
            });
            match ensure_boundary_index(
                Arc::clone(&self.cache),
                fetcher,
                cache_key,
                sql,
                clause.params.clone(),
                self.build_budget,
            )
            .await
            {
                Ok(BuildOutcome::Ready(ix)) => index = Some(ix),
                Ok(BuildOutcome::Building { progress }) => {
                    return Ok(WindowOutcome::Building { progress })
                }
                Err(msg) if msg == BUILD_FORBIDDEN => return Err(DeepError::Forbidden),
                Err(msg) => return Err(DeepError::Build(msg)),
            }
            let ix = index.as_deref().expect("index set above");
            if call.offset >= ix.total {
                return Ok(WindowOutcome::Rows {
                    result: TabularResult {
                        columns: call.columns.to_vec(),
                        ..Default::default()
                    },
                    total: Some(ix.total),
                });
            }
            let (a, b, s) = seek_plan(ix, call.offset, call.limit);
            after = a;
            before = b;
            skip = s;
            total = Some(ix.total);
        }
        let sql = seek::window_sql(
            call.source_sql,
            &keys,
            after,
            before,
            skip,
            call.limit,
            filter_sql,
        )
        .map_err(|e| DeepError::Build(e.to_string()))?;
        let result = exec
            .execute_as_with_params(
                call.ws,
                call.database_id,
                call.viewer,
                &sql,
                &clause.params,
                Limits {
                    max_rows: call.limit as usize,
                    timeout: Duration::from_secs(60),
                },
            )
            .await
            .map_err(|e| match e {
                Error::Forbidden => DeepError::Forbidden,
                other => DeepError::Engine(other),
            })?;
        drop(index);
        Ok(WindowOutcome::Rows { result, total })
    }

    /// Cancel the caller's builds for one tab. Idempotent: nothing running is
    /// not an error.
    pub async fn cancel(&self, workbook: Uuid, tab: &str, viewer: Uuid) {
        let runs: Vec<(String, Arc<BuildRun>)> = {
            let mut map = self.runs.lock().expect("window builds poisoned");
            map.remove(&scope_key(workbook, tab, viewer))
                .map(|m| m.into_iter().collect())
                .unwrap_or_default()
        };
        let deadline = Instant::now() + self.cancel_policy.max;
        for (cache_key, run) in runs {
            let query_id = run.query_id.lock().expect("build run poisoned").clone();
            if let (Some(id), Some(engine)) = (query_id, self.build_engine.as_ref()) {
                let control: &dyn QueryControl = &**engine;
                if let Err(e) = cancel_until_terminal(control, &id, self.cancel_policy).await {
                    tracing::warn!(error = %e, "sheets window build: engine cancel did not confirm");
                }
            }
            let _ = run.cancel.send(true);
            // Wait for the build task to settle, then forget a failed slot so
            // the next window request starts a fresh build.
            loop {
                match self.cache.status(&cache_key) {
                    CacheStatus::Building { .. } if Instant::now() < deadline => {
                        sleep(Duration::from_millis(10)).await;
                    }
                    CacheStatus::Ready(_) => break,
                    _ => {
                        self.cache.evict(&cache_key);
                        break;
                    }
                }
            }
        }
    }
}

/// Runs the boundary statement as the viewer and parses the entries.
struct ExecFetcher {
    exec: Arc<dyn QueryExecPort>,
    engine: Option<Arc<dyn BuildEngine>>,
    ws: Uuid,
    database_id: Uuid,
    viewer: UserId,
    key_types: Vec<String>,
    runs: RunMap,
    scope: String,
    cache_key: String,
}

impl ExecFetcher {
    fn register(&self) -> (Arc<BuildRun>, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        let run = Arc::new(BuildRun {
            cancel: tx,
            query_id: Mutex::new(None),
        });
        self.runs
            .lock()
            .expect("window builds poisoned")
            .entry(self.scope.clone())
            .or_default()
            .insert(self.cache_key.clone(), Arc::clone(&run));
        (run, rx)
    }

    fn unregister(&self, run: &Arc<BuildRun>) {
        let mut map = self.runs.lock().expect("window builds poisoned");
        if let Some(scope) = map.get_mut(&self.scope) {
            if scope
                .get(&self.cache_key)
                .is_some_and(|r| Arc::ptr_eq(r, run))
            {
                scope.remove(&self.cache_key);
            }
            if scope.is_empty() {
                map.remove(&self.scope);
            }
        }
    }

    fn parse(&self, result: TabularResult) -> Result<BoundaryIndex, String> {
        let n = self.key_types.len();
        let mut keys = Vec::with_capacity(result.rows.len());
        let mut total = 0u64;
        for row in &result.rows {
            if row.len() < n + 2 {
                return Err("boundary index row is missing columns".into());
            }
            let entry = self
                .key_types
                .iter()
                .zip(row.iter())
                .map(|(ty, v)| literal_for(ty, v))
                .collect::<Result<Vec<_>, _>>()?;
            total = count_of(&row[n + 1]).ok_or("boundary index total is not a count")?;
            keys.push(entry);
        }
        Ok(BoundaryIndex::new(keys, total, BOUNDARY_STEP))
    }
}

fn count_of(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[async_trait::async_trait]
impl BoundaryFetcher for ExecFetcher {
    async fn fetch_boundaries(
        &self,
        sql: &str,
        params: &[Param],
        _progress: &AtomicU8,
    ) -> Result<BoundaryIndex, String> {
        let (run, mut cancelled) = self.register();
        let limits = Limits {
            // One entry per step: 100M rows → 10,000 entries.
            max_rows: 1_000_000,
            timeout: BUILD_TIMEOUT,
        };
        let started = {
            let run = Arc::clone(&run);
            move |id: String| {
                *run.query_id.lock().expect("build run poisoned") = Some(id);
            }
        };
        let fut = async {
            match &self.engine {
                Some(engine) => {
                    engine
                        .run_boundary(
                            self.ws,
                            self.database_id,
                            self.viewer,
                            sql,
                            params,
                            limits,
                            &started,
                        )
                        .await
                }
                None => {
                    self.exec
                        .execute_as_with_params(
                            self.ws,
                            self.database_id,
                            self.viewer,
                            sql,
                            params,
                            limits,
                        )
                        .await
                }
            }
        };
        let outcome = tokio::select! {
            r = fut => Some(r),
            _ = cancelled.wait_for(|c| *c) => None,
        };
        self.unregister(&run);
        match outcome {
            None => Err(BUILD_CANCELLED.to_string()),
            Some(Err(Error::Forbidden)) => Err(BUILD_FORBIDDEN.to_string()),
            Some(Err(e)) => {
                tracing::warn!(error = %e, "sheets boundary index build failed");
                Err("boundary index build failed".to_string())
            }
            Some(Ok(result)) => self.parse(result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ix(n: u64, total: u64) -> BoundaryIndex {
        BoundaryIndex::new(
            (0..n).map(|i| vec![Literal::Int(i as i64)]).collect(),
            total,
            10,
        )
    }

    #[test]
    fn seek_plan_lands_on_the_bucket_before_the_offset() {
        let index = ix(10, 100);
        // offset 0: no lower bound.
        let (a, b, s) = seek_plan(&index, 0, 5);
        assert_eq!((a, s), (None, 0));
        assert_eq!(b, Some(&[Literal::Int(1)][..]));
        // offset 10 = entry 1's own row: lower = entry 0 (exclusive), skip 9.
        let (a, b, s) = seek_plan(&index, 10, 5);
        assert_eq!(a, Some(&[Literal::Int(0)][..]));
        assert_eq!(s, 9);
        assert_eq!(b, Some(&[Literal::Int(2)][..]));
        // offset 25: lower = entry 2 (row 20), skip rows 21..24.
        let (a, b, s) = seek_plan(&index, 25, 10);
        assert_eq!(a, Some(&[Literal::Int(2)][..]));
        assert_eq!(s, 4);
        // last row 34 → entry 4 (row 40) is the first at or after it.
        assert_eq!(b, Some(&[Literal::Int(4)][..]));
        // past the last entry: no upper bound.
        let (_, b, _) = seek_plan(&index, 95, 5);
        assert_eq!(b, None);
    }

    #[test]
    fn literals_follow_the_column_type() {
        assert_eq!(literal_for("bigint", &json!(7)), Ok(Literal::Int(7)));
        assert_eq!(literal_for("bigint", &json!("7")), Ok(Literal::Int(7)));
        assert_eq!(
            literal_for("decimal(12, 2)", &json!("-0.10")),
            Ok(Literal::Decimal("-0.10".into()))
        );
        assert_eq!(
            literal_for("double", &json!(1.5)),
            Ok(Literal::Double("1.5".into()))
        );
        assert_eq!(
            literal_for("date", &json!("1995-03-14")),
            Ok(Literal::Date("1995-03-14".into()))
        );
        assert_eq!(
            literal_for("timestamp(3)", &json!("2024-01-02 03:04:05.000")),
            Ok(Literal::Timestamp("2024-01-02 03:04:05.000".into()))
        );
        assert_eq!(
            literal_for("varchar", &json!("it's")),
            Ok(Literal::Text("it's".into()))
        );
        assert_eq!(literal_for("varchar", &json!(null)), Ok(Literal::Null));
        assert_eq!(
            literal_for("boolean", &json!(true)),
            Ok(Literal::Bool(true))
        );
        assert!(literal_for("bigint", &json!("x")).is_err());
    }
}
