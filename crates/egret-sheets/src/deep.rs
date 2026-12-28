//! Window service: every ordered window, and past the first screen the boundary
//! index they seek over (spec §6, decisions S1-4…S1-7, S1-9, S1-10).
//!
//! The window route hands this module the tab's pinned `FROM` clause and the
//! columns the session describes. It compiles the filters to bound parameters,
//! builds the total sort order, makes sure the viewer's boundary index exists
//! (or reports `202 building`) and turns `offset` into one bounded seek:
//! an inclusive lower boundary (`>=`, plus the tie run before it) from the entry at or before `offset`, an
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
use egret_query_api::{EngineQueryState, Limits, Param, QueryExecPort, TrackedQueryPort};
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::{sleep, Instant};
use uuid::Uuid;

use crate::cancel::{cancel_until_terminal, CancelError, CancelPolicy, QueryControl, QueryState};
use crate::dto::{ColumnType, SheetTab, ValidationError};
use crate::filters::{self, FilterClause};
use crate::index::{
    ensure_boundary_index, total_order, BoundaryFetcher, BoundaryIndex, BoundaryIndexCache,
    BoundaryIndexKey, BuildOutcome, CacheStatus, PolicyFingerprint, BOUNDARY_STEP, BUILD_BUDGET,
};
use crate::seek::{self, Literal};
use crate::window;

/// Error text a build records when the engine denied the viewer.
pub const BUILD_FORBIDDEN: &str = "boundary index build: forbidden";
/// Error text a build records when it was cancelled.
pub const BUILD_CANCELLED: &str = "boundary index build cancelled";
/// Error text a build records when the engine ran out of memory for it.
pub const BUILD_TOO_LARGE: &str = "boundary index build: too large for the engine";

/// Key candidates probed per source (S1-7 fallback when no key is declared).
const MAX_KEY_CANDIDATES: usize = 3;
/// Probe results kept before the cache is cleared.
const MAX_KEY_CACHE: usize = 4096;
/// Engine time allowed for one key probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// Engine time allowed for one boundary-index build statement.
const BUILD_TIMEOUT: Duration = Duration::from_secs(300);

/// An engine that can name the query a boundary build runs, so a cancel can
/// reach it. Production wires [`PortBuildEngine`]; without one (plain
/// [`QueryExecPort`]) builds are cancelled only by dropping the client.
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

/// Tie-breaker key found per (database, viewer, pinned source): `None` = keyless.
/// Probe answer and the instant it stops being reused.
type KeyCache = Arc<Mutex<HashMap<String, (Option<String>, Instant)>>>;
/// One lock per cache key, so concurrent cold probes share one statement.
type ProbeLocks = Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>;

/// How long a key probe's answer is trusted: a widened row filter or a moved
/// unpinned source can make a proven key non-unique.
const KEY_TTL: Duration = Duration::from_secs(300);
/// How long a failed or timed-out probe is remembered as keyless.
const FAILED_PROBE_TTL: Duration = Duration::from_secs(30);

/// The production [`BuildEngine`]: boundary builds run through a
/// [`TrackedQueryPort`], which names each engine query, so `DELETE
/// …/window-build` reaches the engine (spec S1-10) instead of only dropping
/// the client.
pub struct PortBuildEngine {
    port: Arc<dyn TrackedQueryPort>,
}

impl PortBuildEngine {
    pub fn new(port: Arc<dyn TrackedQueryPort>) -> Self {
        Self { port }
    }
}

#[async_trait::async_trait]
impl QueryControl for PortBuildEngine {
    async fn query_state(&self, query_id: &str) -> Result<QueryState, CancelError> {
        self.port
            .query_state(query_id)
            .await
            .map(|s| match s {
                EngineQueryState::Queued => QueryState::Queued,
                EngineQueryState::Running => QueryState::Running,
                EngineQueryState::Finished => QueryState::Finished,
                EngineQueryState::Failed => QueryState::Failed,
            })
            .map_err(|e| CancelError::Engine(e.to_string()))
    }

    async fn cancel_query(&self, query_id: &str) -> Result<(), CancelError> {
        self.port
            .cancel_query(query_id)
            .await
            .map_err(|e| CancelError::Engine(e.to_string()))
    }

    async fn query_progress(&self, query_id: &str) -> Result<Option<f32>, CancelError> {
        self.port
            .query_progress(query_id)
            .await
            .map_err(|e| CancelError::Engine(e.to_string()))
    }
}

#[async_trait::async_trait]
impl BuildEngine for PortBuildEngine {
    async fn run_boundary(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
        started: &(dyn Fn(String) + Send + Sync),
    ) -> Result<TabularResult, Error> {
        self.port
            .execute_tracked(ws, database_id, principal, sql, params, limits, started)
            .await
    }
}

/// Running builds: scope (workbook/tab/viewer) → cache key → run.
type RunMap = Arc<Mutex<HashMap<String, HashMap<String, Arc<BuildRun>>>>>;

/// One running build the caller may cancel.
struct BuildRun {
    cancel: watch::Sender<bool>,
    query_id: Mutex<Option<String>>,
}

/// Drops a key's singleflight entry when the probing future ends or is dropped.
struct ProbeEntry {
    map: ProbeLocks,
    key: String,
}

impl Drop for ProbeEntry {
    fn drop(&mut self) {
        if let Ok(mut m) = self.map.lock() {
            m.remove(&self.key);
        }
    }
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
    /// How long a key probe's answer is reused.
    pub key_ttl: Duration,
    /// The clock behind [`PolicyFingerprint::fallback`]: its 10-minute window is part of every
    /// index key, so a build asked for again in the next window is a new build. A test that
    /// counts builds holds it still.
    pub policy_clock: fn() -> chrono::DateTime<chrono::Utc>,
    runs: RunMap,
    keys: KeyCache,
    probing: ProbeLocks,
}

impl Default for WindowService {
    fn default() -> Self {
        Self {
            cache: Arc::new(BoundaryIndexCache::default()),
            build_budget: BUILD_BUDGET,
            retry_after_secs: 2,
            build_engine: None,
            cancel_policy: CancelPolicy::default(),
            key_ttl: KEY_TTL,
            policy_clock: chrono::Utc::now,
            runs: Arc::new(Mutex::new(HashMap::new())),
            keys: Arc::new(Mutex::new(HashMap::new())),
            probing: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl WindowService {
    /// Reuse a key probe's answer for `ttl`.
    pub fn with_key_ttl(mut self, ttl: Duration) -> Self {
        self.key_ttl = ttl;
        self
    }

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

/// The key-probe cache key: the viewer's view of one pinned source under the
/// current policy bucket.
pub fn key_cache_key(
    database_id: Uuid,
    viewer: Uuid,
    source_sql: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let policy = serde_json::to_string(&PolicyFingerprint::fallback(now))
        .expect("policy fingerprint serialises");
    format!("{database_id}\n{viewer}\n{policy}\n{source_sql}")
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
    /// The source is a table, not a query: reading one of its columns is cheap.
    pub plain_table: bool,
    pub pins: &'a BTreeMap<String, i64>,
    /// Columns described for the session, in source order.
    pub columns: &'a [EngineColumn],
    pub tab: &'a SheetTab,
    /// The tab's calculated columns compiled over `source_sql` (`CalcPlan::bare` without any):
    /// every statement but the key probe reads `calc.relation`.
    pub calc: &'a crate::calc::CalcPlan,
    pub offset: u64,
    pub limit: u32,
}

/// One boundary-index build for [`WindowService::ensure_index`].
pub struct IndexBuild {
    pub ws: Uuid,
    pub database_id: Uuid,
    pub viewer: UserId,
    pub key: BoundaryIndexKey,
    /// The boundary statement ([`seek::boundary_index_sql`]).
    pub sql: String,
    pub params: Vec<Param>,
    /// Engine type of each sort key, in `sql` key order.
    pub key_types: Vec<String>,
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
    /// The engine ran out of memory building the index.
    TooLarge,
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
    if let Some(ty) = window::cast_type(&t) {
        return Ok(Literal::Typed { ty, value: text });
    }
    if window::base_type(&t) == "varbinary" {
        return Ok(Literal::Binary(text));
    }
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

/// Columns worth probing as a unique key, in source order: named `id`, `*id`
/// or `*key`, of an exactly comparable type (no floating point, no complex
/// types). At most [`MAX_KEY_CANDIDATES`].
pub fn key_candidates(columns: &[EngineColumn]) -> Vec<String> {
    columns
        .iter()
        .filter(|c| {
            let name = c.name.to_ascii_lowercase();
            let named = name.ends_with("id") || name.ends_with("key");
            // The exact base type: `interval …` must not pass as `int`.
            let exact = [
                "bigint", "integer", "int", "smallint", "tinyint", "varchar", "char", "uuid",
                "date", "decimal",
            ]
            .contains(&window::base_type(&c.ty).as_str());
            named && exact
        })
        .take(MAX_KEY_CANDIDATES)
        .map(|c| c.name.clone())
        .collect()
}

/// One statement telling whether `column` is unique and non-null over `source`.
pub fn key_probe_sql(source: &str, column: &str) -> String {
    let c = seek::quote_ident(column);
    format!("SELECT count(*) AS n, count({c}) AS nn, count(DISTINCT {c}) AS d FROM {source}")
}

/// A probe row `(n, nn, d)` proves a key when every row has a distinct non-null value.
pub fn probe_proves_key(result: &TabularResult) -> bool {
    let Some(row) = result.rows.first() else {
        return false;
    };
    let counts: Vec<Option<u64>> = row.iter().take(3).map(count_of).collect();
    matches!(counts.as_slice(), [Some(n), Some(nn), Some(d)] if n == nn && nn == d)
}

/// The engine ran out of memory (Trino `EXCEEDED_*_MEMORY_LIMIT`,
/// `CLUSTER_OUT_OF_MEMORY`): the build is too large, not broken.
pub fn is_engine_memory_error(e: &Error) -> bool {
    let m = e.to_string().to_ascii_lowercase();
    (m.contains("exceeded") && m.contains("memory limit")) || m.contains("out of memory")
}

impl WindowService {
    /// Serve a sorted, filtered or deep window.
    pub async fn window(
        &self,
        exec: Arc<dyn QueryExecPort>,
        call: WindowCall<'_>,
    ) -> Result<WindowOutcome, DeepError> {
        let types: HashMap<String, ColumnType> = call
            .columns
            .iter()
            .map(|c| (c.name.clone(), window::column_type(&c.ty)))
            .collect();
        // Stale filters and sort keys are skipped (S4 spec §4.7); `open` lists them.
        let mut clause: FilterClause =
            filters::compile_with_calc(&call.tab.filters, &types, &call.calc.calc_types())?.value;
        // The relation is the `FROM` of every statement: its placeholders come first.
        let mut params = call.calc.params.clone();
        params.append(&mut clause.params);
        clause.params = params;
        let relation = call.calc.relation.as_str();
        // Validate the sort before any engine call, then order by the sort plus
        // the source's unique key when it has one (S1-7), else every column.
        let unorderable: Vec<String> = call
            .columns
            .iter()
            .filter(|c| !window::is_orderable(&c.ty))
            .map(|c| c.name.clone())
            .collect();
        let sort = call.calc.compile_sort(&call.tab.sort)?.value;
        let names = call.calc.sortable_names(&sort);
        total_order(&sort, None, call.columns, &names, &unorderable)?;
        // The first screen does not wait for the key probe: the key only shortens the order.
        let key = if call.offset < window::FIRST_SCREEN_ROWS {
            None
        } else {
            self.tie_key(
                &exec,
                call.ws,
                call.database_id,
                call.viewer,
                call.source_sql,
                call.columns,
            )
            .await
        };
        let keys = total_order(&sort, key.as_deref(), call.columns, &names, &unorderable)?;
        let filter_sql = (!clause.is_empty()).then_some(clause.sql.as_str());

        let (after, before, skip, total, index);
        if call.offset < window::FIRST_SCREEN_ROWS {
            // The first screen: one top-N, no index.
            index = None;
            after = None;
            before = None;
            skip = call.offset;
            total = None;
        } else {
            let key = BoundaryIndexKey {
                workspace_id: call.ws,
                database_id: call.database_id,
                workbook_id: call.workbook_id,
                tab: call.tab.key.clone(),
                source_sql: call.source_sql.to_string(),
                sort: call.tab.sort.clone(),
                filters: call.tab.filters.clone(),
                viewer: call.viewer.0,
                policy: PolicyFingerprint::fallback((self.policy_clock)()),
                snapshot_ids: call.pins.values().copied().collect(),
                order: keys.iter().map(|k| k.column.clone()).collect(),
                calc: call.calc.fingerprint.clone(),
            };
            let key_types: Vec<String> = keys
                .iter()
                .map(|k| {
                    call.calc
                        .columns
                        .iter()
                        .find(|c| c.name == k.column)
                        .map(|c| c.ty.clone())
                        .unwrap_or_default()
                })
                .collect();
            let sql = seek::boundary_index_sql_typed(
                relation,
                &keys,
                &key_types,
                BOUNDARY_STEP,
                filter_sql,
            )
            .map_err(|e| DeepError::Build(e.to_string()))?;
            match self
                .ensure_index(
                    &exec,
                    IndexBuild {
                        ws: call.ws,
                        database_id: call.database_id,
                        viewer: call.viewer,
                        key,
                        sql,
                        params: clause.params.clone(),
                        key_types,
                    },
                )
                .await?
            {
                BuildOutcome::Ready(ix) => index = Some(ix),
                BuildOutcome::Building { progress } => {
                    return Ok(WindowOutcome::Building { progress })
                }
            }
            let ix = index.as_deref().expect("index set above");
            if call.offset >= ix.total {
                return Ok(WindowOutcome::Rows {
                    result: TabularResult {
                        columns: call.calc.columns.clone(),
                        ..Default::default()
                    },
                    total: Some(ix.total),
                });
            }
            let span = crate::resolved::span_for_rows(
                ix,
                call.offset,
                call.offset + u64::from(call.limit.max(1)),
            );
            after = span.from_key;
            before = span.before;
            skip = span.skip;
            total = Some(ix.total);
        }
        let run = |sql: String, max_rows: usize| {
            let (exec, params) = (&exec, &clause.params);
            async move {
                let limits = Limits {
                    max_rows,
                    timeout: Duration::from_secs(60),
                };
                exec.execute_as_with_params(
                    call.ws,
                    call.database_id,
                    call.viewer,
                    &sql,
                    params,
                    limits,
                )
                .await
                .map_err(|e| match e {
                    Error::Forbidden => DeepError::Forbidden,
                    other => DeepError::Engine(other),
                })
            }
        };
        let window = |filter: Option<&str>| {
            seek::window_sql(
                relation,
                &keys,
                after.as_deref(),
                before.as_deref(),
                skip,
                call.limit,
                filter,
            )
            .map_err(|e| DeepError::Build(e.to_string()))
        };
        // The order reads the whole table. When it starts with a likely key, read that column
        // alone first: whole rows are then read only up to the last value the window needs. A
        // query would be computed twice for that, which costs more than it saves.
        let mut result = None;
        let leading = call
            .columns
            .iter()
            .find(|c| c.name == keys[0].column && key_candidates(call.columns).contains(&c.name))
            .filter(|_| call.plain_table);
        if let (None, Some(leading)) = (&index, leading) {
            let wanted = skip as usize + call.limit as usize;
            let values = run(
                seek::leading_values_sql(relation, &keys[0], wanted, filter_sql),
                wanted,
            )
            .await?;
            let last = values.rows.get(wanted - 1).and_then(|r| r.first());
            let last = last
                .filter(|v| !v.is_null())
                .and_then(|v| literal_for(&leading.ty, v).ok())
                .and_then(|v| seek::up_to_leading(&keys, &v).ok());
            if let Some(range) = last {
                let filter = match filter_sql {
                    Some(filter) => format!("({filter}) AND ({range})"),
                    None => range,
                };
                let rows = run(window(Some(&filter))?, call.limit as usize).await?;
                // A source that is not pinned can lose rows between the two reads.
                result = (rows.rows.len() == call.limit as usize).then_some(rows);
            }
        }
        let result = match result {
            Some(result) => result,
            None => run(window(filter_sql)?, call.limit as usize).await?,
        };
        Ok(WindowOutcome::Rows { result, total })
    }

    /// The viewer's boundary index for `build.key`: ready, or still building
    /// past the budget. Every route that needs the index (window, count,
    /// summary, edge) comes through here, so they share one slot, one engine
    /// query and one cancel (`DELETE …/window-build`).
    pub async fn ensure_index(
        &self,
        exec: &Arc<dyn QueryExecPort>,
        build: IndexBuild,
    ) -> Result<BuildOutcome, DeepError> {
        let cache_key = build.key.cache_key();
        let scope = build.key.scope();
        self.cache.tag(&cache_key, scope);
        let fetcher = Arc::new(ExecFetcher {
            exec: Arc::clone(exec),
            engine: self.build_engine.clone(),
            ws: build.ws,
            database_id: build.database_id,
            viewer: build.viewer,
            key_types: build.key_types,
            runs: Arc::clone(&self.runs),
            scope: scope_key(build.key.workbook_id, &build.key.tab, build.viewer.0),
            cache_key: cache_key.clone(),
        });
        match ensure_boundary_index(
            Arc::clone(&self.cache),
            fetcher,
            cache_key,
            build.sql,
            build.params,
            self.build_budget,
        )
        .await
        {
            Ok(outcome) => Ok(outcome),
            Err(msg) if msg == BUILD_FORBIDDEN => Err(DeepError::Forbidden),
            Err(msg) if msg == BUILD_TOO_LARGE => Err(DeepError::TooLarge),
            Err(msg) => Err(DeepError::Build(msg)),
        }
    }

    /// The source's unique non-null key column, probed per (database, viewer,
    /// pinned source, policy bucket) and cached for `key_ttl`. No catalog in S1
    /// declares keys, so a candidate is accepted only when the engine proves it
    /// unique over the rows this viewer sees. Concurrent cold callers for one
    /// key share a single probe (singleflight). A failed or timed-out probe is
    /// remembered as keyless for `FAILED_PROBE_TTL` only, so a broken source
    /// is not re-probed by every request yet a transient error heals quickly.
    pub async fn tie_key(
        &self,
        exec: &Arc<dyn QueryExecPort>,
        ws: Uuid,
        database_id: Uuid,
        viewer: UserId,
        source_sql: &str,
        columns: &[EngineColumn],
    ) -> Option<String> {
        let cache_key = key_cache_key(database_id, viewer.0, source_sql, (self.policy_clock)());
        if let Some(hit) = self.cached_key(&cache_key) {
            return hit;
        }
        let lock = self
            .probing
            .lock()
            .expect("probe locks poisoned")
            .entry(cache_key.clone())
            .or_default()
            .clone();
        // Removes the entry however this future ends: a cache hit after the
        // wait, a finished probe, or the caller dropping it (client disconnect).
        let _entry = ProbeEntry {
            map: self.probing.clone(),
            key: cache_key.clone(),
        };
        let _flight = lock.lock().await;
        // The probe we waited on has stored its answer.
        if let Some(hit) = self.cached_key(&cache_key) {
            return hit;
        }
        let mut found = None;
        let mut ttl = self.key_ttl;
        for column in key_candidates(columns) {
            let probe = exec
                .execute_as(
                    ws,
                    database_id,
                    viewer,
                    &key_probe_sql(source_sql, &column),
                    Limits {
                        max_rows: 1,
                        timeout: PROBE_TIMEOUT,
                    },
                )
                .await;
            match probe {
                Ok(result) if probe_proves_key(&result) => {
                    found = Some(column);
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "sheets window: key probe failed; treating source as keyless briefly");
                    found = None;
                    ttl = FAILED_PROBE_TTL.min(self.key_ttl);
                    break;
                }
            }
        }
        {
            let mut cache = self.keys.lock().expect("key cache poisoned");
            if cache.len() >= MAX_KEY_CACHE {
                cache.clear();
            }
            cache.insert(cache_key.clone(), (found.clone(), Instant::now() + ttl));
        }
        found
    }

    /// `Some(answer)` while a stored probe answer is still fresh.
    fn cached_key(&self, cache_key: &str) -> Option<Option<String>> {
        let cache = self.keys.lock().expect("key cache poisoned");
        match cache.get(cache_key) {
            Some((hit, expires)) if Instant::now() < *expires => Some(hit.clone()),
            _ => None,
        }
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
        let mut entries: Vec<(u64, u64, Vec<Literal>)> = Vec::with_capacity(result.rows.len());
        let mut total = 0u64;
        for row in &result.rows {
            if row.len() < n + 3 {
                return Err("boundary index row is missing columns".into());
            }
            let entry = self
                .key_types
                .iter()
                .zip(row.iter())
                .map(|(ty, v)| literal_for(ty, v))
                .collect::<Result<Vec<_>, _>>()?;
            let rn = count_of(&row[n]).ok_or("boundary index rn is not a count")?;
            total = count_of(&row[n + 1]).ok_or("boundary index total is not a count")?;
            // `dup` = rows equal to this boundary tuple that sort before it.
            let dup = count_of(&row[n + 2]).ok_or("boundary index dup is not a count")?;
            if rn == 0 || dup > rn - 1 {
                return Err("boundary index dup is out of range".into());
            }
            entries.push((rn, dup, entry));
        }
        // The statement has no ORDER BY: the engine returns the boundary rows
        // in any order. `rn` is a unique row_number filtered to `rn % step = 1`,
        // so exactly ceil(total / step) entries means none is missing; fewer
        // (a truncated result) would make a seek land on the wrong rows.
        entries.sort_unstable_by_key(|(rn, _, _)| *rn);
        if entries.len() as u64 != total.div_ceil(BOUNDARY_STEP) {
            return Err("boundary index is incomplete".into());
        }
        let dups = entries.iter().map(|(_, d, _)| *d).collect();
        let keys = entries.into_iter().map(|(_, _, k)| k).collect();
        Ok(BoundaryIndex::new(keys, dups, total, BOUNDARY_STEP))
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
        progress: &AtomicU8,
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
        // One poller per build (not per waiter): it dies with this select.
        let poller = async {
            match &self.engine {
                Some(engine) => {
                    let control: &dyn QueryControl = &**engine;
                    crate::progress::poll_progress(control, &run.query_id, progress).await
                }
                None => std::future::pending().await,
            }
        };
        let outcome = tokio::select! {
            r = fut => Some(r),
            _ = cancelled.wait_for(|c| *c) => None,
            _ = poller => unreachable!("the progress poller never ends"),
        };
        self.unregister(&run);
        match outcome {
            None => Err(BUILD_CANCELLED.to_string()),
            Some(Err(Error::Forbidden)) => Err(BUILD_FORBIDDEN.to_string()),
            Some(Err(e)) if is_engine_memory_error(&e) => {
                tracing::warn!(error = %e, "sheets boundary index build: engine out of memory");
                Err(BUILD_TOO_LARGE.to_string())
            }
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
    use std::sync::Mutex as StdMutex;

    fn ec(name: &str, ty: &str) -> EngineColumn {
        EngineColumn {
            name: name.into(),
            ty: ty.into(),
        }
    }

    #[test]
    fn key_candidates_are_named_ids_or_keys_of_exact_types() {
        let cols = [
            ec("orderkey", "bigint"),
            ec("custkey", "bigint"),
            ec("orderstatus", "varchar(1)"),
            ec("totalprice", "double"),
            ec("price_id", "double"),
            ec("comment", "varchar(79)"),
            ec("uuid_id", "uuid"),
            ec("row_key", "varchar"),
        ];
        assert_eq!(
            key_candidates(&cols),
            vec!["orderkey", "custkey", "uuid_id"]
        );
        assert!(key_candidates(&[ec("name", "varchar"), ec("amount", "bigint")]).is_empty());
    }

    #[test]
    fn interval_columns_are_not_key_candidates() {
        let cols = [
            ec("span_id", "interval day to second"),
            ec("gap_key", "interval year to month"),
            ec("pt_id", "point"),
        ];
        assert!(key_candidates(&cols).is_empty());
    }

    #[test]
    fn engine_types_without_literal_syntax_get_typed_literals() {
        let u = "123e4567-e89b-12d3-a456-426614174000";
        assert_eq!(
            literal_for("uuid", &json!(u)),
            Ok(Literal::Typed {
                ty: "uuid".into(),
                value: u.into()
            })
        );
        assert_eq!(
            literal_for("time(3)", &json!("12:34:56.789")),
            Ok(Literal::Typed {
                ty: "time(3)".into(),
                value: "12:34:56.789".into()
            })
        );
        assert_eq!(
            literal_for("varbinary", &json!("AQID")),
            Ok(Literal::Binary("AQID".into()))
        );
        assert_eq!(
            literal_for("varchar(5)", &json!("ab")),
            Ok(Literal::Text("ab".into()))
        );
    }

    /// Counts probe statements; optionally fails them, optionally slowly.
    struct ProbeExec {
        calls: std::sync::atomic::AtomicUsize,
        fail: std::sync::atomic::AtomicBool,
        delay: Duration,
    }

    impl ProbeExec {
        fn new(fail: bool, delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                calls: Default::default(),
                fail: std::sync::atomic::AtomicBool::new(fail),
                delay,
            })
        }
        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl QueryExecPort for ProbeExec {
        async fn describe_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
        ) -> Result<Vec<EngineColumn>, Error> {
            Ok(vec![])
        }
        async fn execute_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
            _: Limits,
        ) -> Result<TabularResult, Error> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            sleep(self.delay).await;
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::InvalidInput("boom".into()));
            }
            Ok(TabularResult {
                rows: vec![vec![json!(5), json!(5), json!(5)]],
                ..Default::default()
            })
        }

        /// The columns never change here.
        async fn schema_log_as_service(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            _: std::time::Duration,
        ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
            let line = |id| egret_query_api::SchemaLogLine {
                snapshot: Some(id),
                schema: Some(0),
                entries: 1,
            };
            Ok((0..1_000).map(line).collect())
        }
    }

    async fn probe(svc: &WindowService, exec: &Arc<ProbeExec>) -> Option<String> {
        let port: Arc<dyn QueryExecPort> = exec.clone();
        svc.tie_key(
            &port,
            Uuid::nil(),
            Uuid::nil(),
            UserId(Uuid::nil()),
            "SELECT 1",
            &[ec("orderkey", "bigint")],
        )
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_cold_probes_for_one_key_run_one_statement() {
        let svc = Arc::new(WindowService::default());
        let exec = ProbeExec::new(false, Duration::from_millis(200));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let (svc, exec) = (svc.clone(), exec.clone());
            tasks.push(tokio::spawn(async move { probe(&svc, &exec).await }));
        }
        for t in tasks {
            assert_eq!(t.await.unwrap().as_deref(), Some("orderkey"));
        }
        assert_eq!(exec.calls(), 1, "one probe, seven waiters");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_probe_is_cached_as_keyless_for_a_short_while() {
        let svc = WindowService::default();
        let exec = ProbeExec::new(true, Duration::ZERO);
        assert_eq!(probe(&svc, &exec).await, None);
        assert_eq!(probe(&svc, &exec).await, None);
        assert_eq!(exec.calls(), 1, "the failure is remembered");
        tokio::time::advance(FAILED_PROBE_TTL + Duration::from_secs(1)).await;
        exec.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            probe(&svc, &exec).await.as_deref(),
            Some("orderkey"),
            "after the short TTL the probe runs again and can succeed"
        );
        assert_eq!(exec.calls(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_probe_leaves_no_singleflight_entry() {
        let svc = WindowService::default();
        let exec = ProbeExec::new(false, Duration::from_secs(10));
        // The client disconnects mid-probe: the future is dropped at the timeout.
        let r = tokio::time::timeout(Duration::from_secs(1), probe(&svc, &exec)).await;
        assert!(r.is_err(), "probe was still running");
        assert!(svc.probing.lock().unwrap().is_empty(), "entry leaked");
    }

    #[test]
    fn a_probe_proves_a_key_only_when_unique_and_non_null() {
        let r = |n: Value, nn: Value, d: Value| TabularResult {
            rows: vec![vec![n, nn, d]],
            ..Default::default()
        };
        assert!(probe_proves_key(&r(json!(5), json!(5), json!(5))));
        assert!(probe_proves_key(&r(json!("5"), json!("5"), json!(5))));
        assert!(
            !probe_proves_key(&r(json!(5), json!(5), json!(4))),
            "a duplicate"
        );
        assert!(
            !probe_proves_key(&r(json!(5), json!(4), json!(4))),
            "a null"
        );
        assert!(!probe_proves_key(&TabularResult::default()));
        assert_eq!(
            key_probe_sql("t FOR VERSION AS OF 1", "a\"b"),
            "SELECT count(*) AS n, count(\"a\"\"b\") AS nn, count(DISTINCT \"a\"\"b\") AS d FROM t FOR VERSION AS OF 1"
        );
    }

    #[test]
    fn engine_memory_errors_are_recognised() {
        assert!(is_engine_memory_error(&Error::InvalidInput(
            "Query exceeded per-node memory limit of 307MB".into()
        )));
        assert!(is_engine_memory_error(&Error::InvalidInput(
            "Query killed because the cluster is out of memory".into()
        )));
        assert!(!is_engine_memory_error(&Error::InvalidInput(
            "line 1:8: Column 'x' cannot be resolved".into()
        )));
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

    /// A table `(id bigint, n bigint)` that sorts, filters `"id" <= / >= x` and limits.
    struct IdTable {
        rows: StdMutex<Vec<(Option<i64>, i64)>>,
        log: StdMutex<Vec<String>>,
        /// Rows left after the first statement (a source that is not pinned).
        shrink_to: Option<usize>,
    }

    fn number_after(sql: &str, pat: &str) -> Option<i64> {
        let rest = &sql[sql.find(pat)? + pat.len()..];
        rest.split(|c: char| !c.is_ascii_digit() && c != '-')
            .next()?
            .parse()
            .ok()
    }

    #[async_trait::async_trait]
    impl QueryExecPort for IdTable {
        async fn describe_as(
            &self,
            _ws: Uuid,
            _database_id: Uuid,
            _principal: UserId,
            _sql: &str,
        ) -> Result<Vec<EngineColumn>, Error> {
            unreachable!("a window describes nothing")
        }

        async fn execute_as(
            &self,
            _ws: Uuid,
            _database_id: Uuid,
            _principal: UserId,
            sql: &str,
            _limits: Limits,
        ) -> Result<TabularResult, Error> {
            self.log.lock().unwrap().push(sql.to_string());
            let mut table = self.rows.lock().unwrap();
            let mut rows = table.clone();
            if let Some(keep) = self.shrink_to {
                table.truncate(keep);
            }
            let desc = sql.contains("\"id\" DESC");
            rows.sort_by_key(|(id, n)| (id.is_none(), id.map(|i| if desc { -i } else { i }), *n));
            if let Some(max) = number_after(sql, "\"id\" <= ") {
                rows.retain(|(id, _)| id.is_some_and(|i| i <= max));
            }
            if let Some(min) = number_after(sql, "\"id\" >= ") {
                rows.retain(|(id, _)| id.is_some_and(|i| i >= min));
            }
            let skip = number_after(sql, " OFFSET ").unwrap_or(0) as usize;
            let limit = number_after(sql, " LIMIT ").unwrap() as usize;
            Ok(TabularResult {
                rows: rows
                    .into_iter()
                    .skip(skip)
                    .take(limit)
                    .map(|(id, n)| match sql.starts_with("SELECT *") {
                        true => vec![json!(id), json!(n)],
                        false => vec![json!(id)],
                    })
                    .collect(),
                ..Default::default()
            })
        }
    }

    /// The first screen of `rows` and the statements it took.
    async fn first_screen(
        rows: Vec<(Option<i64>, i64)>,
        sort: serde_json::Value,
        offset: u64,
        shrink_to: Option<usize>,
        plain_table: bool,
    ) -> (Vec<(Option<i64>, i64)>, Vec<String>) {
        let tab: SheetTab = serde_json::from_value(json!({
            "key": "t1", "name": "T", "kind": "data",
            "source": { "type": "table", "database_id": Uuid::nil(), "catalog": "c",
                        "schema": "s", "table": "t" },
            "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": sort, "filters": [],
        }))
        .unwrap();
        let cols = [ec("n", "bigint"), ec("id", "bigint")];
        let table = Arc::new(IdTable {
            rows: StdMutex::new(rows),
            log: StdMutex::default(),
            shrink_to,
        });
        let outcome = WindowService::default()
            .window(
                table.clone(),
                WindowCall {
                    ws: Uuid::nil(),
                    workbook_id: Uuid::nil(),
                    viewer: UserId(Uuid::nil()),
                    database_id: Uuid::nil(),
                    source_sql: "t",
                    plain_table,
                    pins: &BTreeMap::new(),
                    columns: &cols,
                    tab: &tab,
                    calc: &crate::calc::CalcPlan::bare("t", &cols),
                    offset,
                    limit: 100,
                },
            )
            .await
            .unwrap();
        let WindowOutcome::Rows { result, .. } = outcome else {
            panic!("a first screen builds nothing")
        };
        let log = table.log.lock().unwrap().clone();
        let shown = result
            .rows
            .iter()
            .map(|r| (r[0].as_i64(), r[1].as_i64().unwrap()))
            .collect();
        (shown, log)
    }

    #[tokio::test]
    async fn the_first_screen_reads_whole_rows_only_up_to_the_last_key_it_shows() {
        // Three rows for each id: the last value is a tie the window cuts through.
        let rows: Vec<_> = (0..900).map(|i| (Some(i / 3), 1_000 - i)).collect();
        for (sort, offset) in [
            (json!([]), 0),
            (json!([]), 50),
            (json!([{ "column": "id", "dir": "desc" }]), 0),
        ] {
            let desc = sort != json!([]);
            let mut expected = rows.clone();
            expected.sort_by_key(|(id, n)| (id.map(|i| if desc { -i } else { i }), *n));
            let (shown, log) = first_screen(rows.clone(), sort, offset, None, true).await;
            let from = offset as usize;
            assert_eq!(shown, expected[from..from + 100], "{log:?}");
            assert_eq!(log.len(), 2, "{log:?}");
            assert!(
                log[0].starts_with("SELECT \"id\" FROM t ORDER BY "),
                "{log:?}"
            );
            assert!(log[1].contains(if desc { "\"id\" >= " } else { "\"id\" <= " }));
        }
    }

    #[tokio::test]
    async fn the_first_screen_of_a_query_is_one_ordered_read() {
        let rows: Vec<_> = (0..400).rev().map(|i| (Some(i), i)).collect();
        let (shown, log) = first_screen(rows, json!([]), 0, None, false).await;
        assert_eq!(shown, (0..100).map(|i| (Some(i), i)).collect::<Vec<_>>());
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(!log[0].contains("WHERE"), "{log:?}");
    }

    #[tokio::test]
    async fn a_first_screen_that_reaches_empty_keys_or_the_end_reads_without_a_bound() {
        let nulls: Vec<_> = (0..300).map(|i| ((i < 40).then_some(i), i)).collect();
        let short: Vec<_> = (0..60).map(|i| (Some(i), i)).collect();
        for (rows, expected) in [(nulls, 100), (short, 60)] {
            let (shown, log) = first_screen(rows.clone(), json!([]), 0, None, true).await;
            assert_eq!(shown, rows[..expected]);
            assert!(!log[1].contains("WHERE"), "{log:?}");
        }
    }

    #[tokio::test]
    async fn a_first_screen_short_of_rows_because_the_source_changed_is_read_again() {
        let rows: Vec<_> = (0..400).map(|i| (Some(i % 200), i)).collect();
        let (shown, log) = first_screen(rows, json!([]), 0, Some(150), true).await;
        assert_eq!(log.len(), 3, "{log:?}");
        assert_eq!(shown.len(), 100);
    }
}
