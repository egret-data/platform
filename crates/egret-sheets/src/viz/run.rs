//! Run a pivot or chart as the viewer on the source tab's session pins (S3 spec §6.2, §6.5).
//!
//! Order of checks: read on the workbook → the tab → the source tab's session → the source
//! resolves for the viewer (`source_forbidden`) → Trino only → a run slot → **a re-run's hit**
//! → the viewer's columns → plan → cache → the engine as the viewer. Nothing evaluated is
//! stored; the cache holds answers per viewer and per session pins, for [`super::cache::TTL`].
//!
//! # A re-run is served before the column probes (L1)
//!
//! The plan, and so the cache key, needs the source's columns, which only an engine round trip
//! (`SELECT * … LIMIT 0` as the viewer) gives. A re-run skips it through [`RunIndex`]: a
//! request key of everything the answer depends on that is known without the engine maps to
//! the key the probed run stored. What the probe fed, and how each is covered:
//!
//! * **the columns and their types** → the plan's SQL (fields, temporal units). On a session
//!   they are the pinned snapshot's, held in the key by the pins; without one the table is read
//!   live, as the answer already was for [`super::cache::TTL`].
//! * **the viewer's mask flags** (`masked` warning, `masked_fields`) → re-read from the database
//!   on every hit, the source's for its probed column names and each lookup table's for its
//!   own (a calculated column that reads a masked lookup column is masked); any change misses.
//! * **calculated columns and lookups** → the source tab (with its formulas) is in the key, and
//!   so are the lookups each resolved for the viewer now. Without a session a formula reads the
//!   clock and the lookups' current snapshots, which only the engine knows: such a run never
//!   takes this path.
//! * **`error_probes`** (the `calc_errors` warning) come from the plan, so from the inputs above.
//! * **`viz_max_rows`** (the cut and its warning) is in the key.
//!
//! Permission stays ahead of it: the workbook read, the session, and `source::resolve` (the
//! viewer's own source right) run on every request, hit or not.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_core::{Error, WorkspaceContext};
use egret_query_api::{Engine, Limits};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::dto::ValidationError;
use crate::dto::{PivotState, RangeSource};
use crate::dto::{
    SheetTab, TabKind, VizColumn, VizRunRequest, VizRunResponse, VizWarning, VizWarningCode,
    WorkbookDoc,
};
use crate::pivot_engine::{PivotGap, Wait, Want};
use crate::routes_cells::{check_session, with_model};
use crate::routes_workbook::{
    calc_lookups, calc_plan, data_source, describe, domain, find_tab, lookup_sources,
    readable_workbook, scrubbed_engine_error, session_error, source_error, LookupPins,
    SheetsApiState, SheetsHttpError, SheetsResult,
};
use crate::session::SessionClaims;
use crate::settings::SheetsSettings;
use crate::sheet::cache::CacheKey;
use crate::viz::cache::{CachedViz, LookupFlags, RunEntry, RunIndex, VizCache, VizKey};
use crate::viz::plan::{plan, VizInput};
use crate::viz::range::{aggregate, check_range, range_table};
use crate::viz::{parse_metric, Labels, MetricRef, SheetViz, VizError, PIVOT_TYPE};
use crate::{calc, source};
use egret_core::http::ApiError;

/// 4 concurrent viz runs per viewer (spec §6.2).
pub const MAX_CONCURRENT_RUNS: usize = 4;
/// Of those, the most a viewer's dashboard tiles hold at once: the last one is kept for the
/// viewer's own editor run, so a dashboard full of tiles never turns it into a 429.
pub const MAX_TILE_RUNS: usize = MAX_CONCURRENT_RUNS - 1;
/// Engine timeout (S1 `TAB_QUERY_TIMEOUT`).
pub const RUN_TIMEOUT: Duration = Duration::from_secs(60);
/// `sheets.viz_max_rows` default and ceiling (spec §7.4).
pub const DEFAULT_MAX_ROWS: i64 = 10_000;
/// A dashboard tile's whole time, slot wait and engine run together: a dashboard runs its
/// tiles at once, so past their 3 slots ([`MAX_TILE_RUNS`]) they queue instead of failing,
/// and the answer still comes before a common 60 s proxy limit.
pub const TILE_BUDGET: Duration = Duration::from_secs(55);

tokio::task_local! {
    /// When a run in this task must have answered: it waits for a slot until then, and the
    /// engine gets what is left. Unset (the Sheets routes) is no slot wait, the 429 of spec
    /// §6.2, and the engine gets [`VizService::timeout`]. The dashboard port sets it to
    /// [`TILE_BUDGET`] from the tile's start.
    pub(crate) static DEADLINE: tokio::time::Instant;
}

/// The engine time a run in this task may take: [`VizService::timeout`], cut to what is left
/// of the task's [`DEADLINE`].
pub(crate) fn engine_timeout(vs: &VizService) -> Duration {
    DEADLINE
        .try_with(|d| d.saturating_duration_since(tokio::time::Instant::now()))
        .map_or(vs.timeout, |left| left.min(vs.timeout))
}

/// Cache, per-viewer run limit and timeout of the viz routes. Lives in `SheetService`.
#[derive(Clone)]
pub struct VizService {
    pub cache: Arc<VizCache>,
    /// A re-run's way to its answer before the column probes (see the module doc).
    pub index: Arc<RunIndex>,
    pub timeout: Duration,
    pub max_concurrent: usize,
    /// Of [`Self::max_concurrent`], the most a viewer's tiles (runs with a [`DEADLINE`]) hold.
    pub max_tiles: usize,
    running: Arc<Mutex<HashMap<Uuid, Held>>>,
    freed: Arc<tokio::sync::Notify>,
    /// Runs waiting for a slot right now.
    waiting: Arc<std::sync::atomic::AtomicUsize>,
    /// What is remembered of the pivots shown in sheets (G4); no value is in it.
    pub pivots: Arc<crate::pivot_engine::PivotMemory>,
    /// How long `pivots/run` and an export take for the pivots of a sheet, slot waits included;
    /// a tile's time by default, and for the same reason.
    pub pivot_budget: Duration,
}

impl Default for VizService {
    fn default() -> Self {
        Self::with_cache_bytes(64 * 1024 * 1024)
    }
}

/// The run slots one viewer holds: all of them, and how many of those are tiles'.
#[derive(Default)]
struct Held {
    all: usize,
    tiles: usize,
}

/// One of a viewer's run slots; released on drop (also when the request is cancelled).
pub struct RunSlot {
    running: Arc<Mutex<HashMap<Uuid, Held>>>,
    freed: Arc<tokio::sync::Notify>,
    viewer: Uuid,
    tile: bool,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        let mut g = self.running.lock().unwrap();
        if let Some(h) = g.get_mut(&self.viewer) {
            h.all -= 1;
            if self.tile {
                h.tiles -= 1;
            }
            if h.all == 0 {
                g.remove(&self.viewer);
            }
        }
        drop(g);
        self.freed.notify_waiters();
    }
}

/// One run counted in [`VizService::waiting`] for as long as it lives.
struct WaitingPlace<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> WaitingPlace<'a> {
    fn new(n: &'a std::sync::atomic::AtomicUsize) -> Self {
        n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(n)
    }
}

impl Drop for WaitingPlace<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl VizService {
    pub fn with_cache_bytes(bytes: usize) -> Self {
        Self {
            cache: Arc::new(VizCache::new(bytes)),
            index: Arc::default(),
            timeout: RUN_TIMEOUT,
            max_concurrent: MAX_CONCURRENT_RUNS,
            max_tiles: MAX_TILE_RUNS,
            running: Arc::default(),
            freed: Arc::default(),
            waiting: Arc::default(),
            pivots: Arc::default(),
            pivot_budget: TILE_BUDGET,
        }
    }

    /// Empty caches that read the time from `now`, for tests that move it by hand.
    pub fn with_clock(mut self, now: crate::viz::cache::Clock) -> Self {
        self.cache = Arc::new(VizCache::default().with_clock(now.clone()));
        self.index = Arc::new(RunIndex::default().with_clock(now.clone()));
        self.pivots = Arc::new(crate::pivot_engine::PivotMemory::with_clock(now));
        self
    }

    pub fn with_timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }

    /// A slot for `viewer`, or `None` when they already hold the maximum.
    pub fn try_slot(&self, viewer: Uuid) -> Option<RunSlot> {
        self.take(viewer, false)
    }

    /// A tile's slot for `viewer`: `None` also when their tiles already hold
    /// [`Self::max_tiles`], so one slot stays for their editor.
    pub fn try_tile_slot(&self, viewer: Uuid) -> Option<RunSlot> {
        self.take(viewer, true)
    }

    fn take(&self, viewer: Uuid, tile: bool) -> Option<RunSlot> {
        let mut g = self.running.lock().unwrap();
        let h = g.entry(viewer).or_default();
        if h.all >= self.max_concurrent || (tile && h.tiles >= self.max_tiles) {
            if h.all == 0 {
                g.remove(&viewer);
            }
            return None;
        }
        h.all += 1;
        if tile {
            h.tiles += 1;
        }
        Some(RunSlot {
            running: self.running.clone(),
            freed: self.freed.clone(),
            viewer,
            tile,
        })
    }

    /// Runs waiting for a slot right now.
    pub fn waiting(&self) -> usize {
        self.waiting.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A slot for `viewer`. A run with this task's [`DEADLINE`] (a tile) takes a tile's slot
    /// and waits until then for one to free up; any other run takes one try. `None` when none
    /// was had.
    pub async fn slot(&self, viewer: Uuid) -> Option<RunSlot> {
        let Ok(deadline) = DEADLINE.try_with(|d| *d) else {
            return self.try_slot(viewer);
        };
        loop {
            // Registered before the check, so a slot freed in between still wakes it.
            let freed = self.freed.notified();
            if let Some(slot) = self.try_tile_slot(viewer) {
                return Some(slot);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            // Counted while it waits, and uncounted on drop too: a client that goes away
            // mid-wait drops this future without reaching the line after the await.
            let place = WaitingPlace::new(&self.waiting);
            let woke = tokio::time::timeout_at(deadline, freed).await;
            drop(place);
            if woke.is_err() {
                return None;
            }
        }
    }
}

/// The viz the engine answers and the data tab it reads (spec §6.2): a chart on a pivot is the
/// chart's own spec with the pivot's filters and the temporal units of the fields it shows, over the pivot's source tab.
/// `viz` is the saved viz or the draft. A sheet-range source is B5's.
pub(crate) fn effective_viz(
    doc: &WorkbookDoc,
    viz: &SheetViz,
) -> Result<(SheetTab, SheetViz), VizError> {
    let data_tab = |key: &str| -> Result<SheetTab, VizError> {
        crate::doc::resolve_source(doc, key)
            .map(|s| s.to_data_tab())
            .ok_or(VizError::SourceMissing)
    };
    if let Some(key) = &viz.source.tab {
        return Ok((data_tab(key)?, viz.clone()));
    }
    if let Some(pivot_key) = &viz.source.pivot {
        let (_, pivot_viz) = crate::doc::resolve_viz(doc, pivot_key)
            .filter(|(h, _)| h.kind != TabKind::Chart)
            .filter(|(_, v)| v.viz_type == "pivot_table")
            .ok_or(VizError::SourceMissing)?;
        let p: SheetViz = Some(pivot_viz)
            .and_then(|v| serde_json::to_value(v).ok())
            .and_then(|v| serde_json::from_value(v).ok())
            .ok_or(VizError::SourceMissing)?;
        let tab = data_tab(p.source.tab.as_deref().ok_or(VizError::SourceMissing)?)?;
        let mut eff = viz.clone();
        eff.source = p.source.clone();
        eff.filters = p.filters.clone();
        // Only the fields the chart shows: a unit on a field it does not select is refused by the
        // plan (spec §5: a chart's fields are a subset of the pivot's).
        let shown = |k: &String| {
            let sp = &viz.params.spec;
            sp.dimensions.contains(k)
                || sp.columns.contains(k)
                || super::plan::boxplot_category(sp) == Some(k)
        };
        for (k, u) in p
            .params
            .spec
            .temporal_units
            .iter()
            .filter(|(k, _)| shown(k))
        {
            eff.params
                .spec
                .temporal_units
                .entry(k.clone())
                .or_insert_with(|| u.clone());
        }
        return Ok((tab, eff));
    }
    Err(VizError::RangeSource)
}

pub(crate) fn to_internal(v: &crate::dto::SheetViz) -> SheetsResult<SheetViz> {
    serde_json::to_value(v)
        .and_then(serde_json::from_value)
        .map_err(|e| ValidationError::new("viz", format!("the viz cannot be read: {e}")).into())
}

/// The one mapping of a [`VizError`] to a response, for open, run and drill: its code (spec §6.3),
/// a fixed sentence and, for `viz_field_missing`, the ids. Never engine text.
pub(crate) fn viz_http(e: VizError, labels: &Labels) -> ApiError<SheetsHttpError> {
    match e {
        VizError::RangeSource => domain(SheetsHttpError::NotImplemented),
        VizError::FieldMissing(ref ids) => domain(SheetsHttpError::Viz {
            code: e.code(),
            message: e.message(labels),
            fields: ids.clone(),
        }),
        VizError::AggregateNotAllowed { .. } | VizError::SourceMissing | VizError::CellsGone => {
            domain(SheetsHttpError::Viz {
                code: e.code(),
                message: e.message(labels),
                fields: Vec::new(),
            })
        }
        other => ValidationError::new("viz", other.message(labels)).into(),
    }
}

fn thousands(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn count_of(v: &serde_json::Value) -> u64 {
    match v {
        serde_json::Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    }
    .unwrap_or(0)
}

/// Answer every `-0.0` as `0.0`. The engine groups the two together, as in Explore, but labels
/// the group with the first value it met, so rows of one result can disagree on the spelling.
fn zero_negative_zeros(rows: &mut [Vec<serde_json::Value>]) {
    for v in rows.iter_mut().flatten() {
        if v.as_f64().is_some_and(|f| f == 0.0 && f.is_sign_negative()) {
            *v = serde_json::Value::from(0.0);
        }
    }
}

/// Rows of detail: when the result carries rollup flags (`__grp_*`), only the rows where no
/// field is rolled up, so a row is counted once whatever the subtotals are.
fn detail_rows<'a>(
    columns: &[VizColumn],
    rows: &'a [Vec<serde_json::Value>],
) -> Vec<&'a Vec<serde_json::Value>> {
    let grp: Vec<usize> = columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name.starts_with("__grp_"))
        .map(|(i, _)| i)
        .collect();
    rows.iter()
        .filter(|r| grp.iter().all(|&i| r.get(i).map(count_of) == Some(0)))
        .collect()
}

/// The fields the viz selects, in order, once each.
fn used_fields(viz: &SheetViz) -> Vec<String> {
    let s = &viz.params.spec;
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    };
    for d in s.dimensions.iter().chain(&s.columns) {
        push(d);
    }
    for m in &s.metrics {
        if let Ok(MetricRef::Field { field, .. }) = parse_metric(m) {
            push(&field);
        }
    }
    if let Some(b) = &s.boxplot {
        push(&b.category);
        push(&b.value);
    }
    out
}

/// `POST …/tabs/{tab}/viz/run`.
pub async fn run_viz(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    tab_key: &str,
    req: VizRunRequest,
    settings: &SheetsSettings,
) -> SheetsResult<VizRunResponse> {
    // Rights first: the workbook is readable by the viewer or nothing else runs.
    let wb = readable_workbook(st, ctx, id).await?;
    run_loaded(st, ctx, wb, tab_key, req, settings).await
}

/// The run of an already loaded, live workbook. The route has checked read access to the
/// workbook; a dashboard tile (decision O3) has not, and relies on the source check below,
/// which is the viewer's own and is never skipped. `settings` are the workspace's, read once by
/// the caller.
pub(crate) async fn run_loaded(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: crate::dto::Workbook,
    tab_key: &str,
    req: VizRunRequest,
    settings: &SheetsSettings,
) -> SheetsResult<VizRunResponse> {
    let max_calc_columns = settings.max_calc_columns;
    let tab = find_tab(&wb.doc, tab_key)?;
    if !matches!(tab.kind, TabKind::Pivot | TabKind::Chart) {
        return Err(ValidationError::new("tab", "only pivot and chart tabs can be run").into());
    }
    let dto_viz = req
        .draft
        .as_ref()
        .or(tab.viz.as_ref())
        .ok_or_else(|| ValidationError::new("viz", "this tab has no viz to run"))?;
    let viz = to_internal(dto_viz)?;
    if viz.source.range.is_some() {
        return match run_range(st, ctx, &wb, &viz, &req.session).await {
            // The sheet content was pruned by a save since the row was read: once more on the
            // fresh row (the caller's read check was on this same workbook).
            Err(e) if crate::routes_cells::moved_on(&e) => {
                let fresh = crate::store::get(&st.db, ctx.workspace_id, wb.id)
                    .await?
                    .filter(|w| w.deleted_at.is_none())
                    .ok_or_else(|| Error::NotFound("sheet".into()))?;
                let tab = find_tab(&fresh.doc, tab_key)?;
                let dto_viz = req
                    .draft
                    .as_ref()
                    .or(tab.viz.as_ref())
                    .ok_or_else(|| ValidationError::new("viz", "this tab has no viz to run"))?;
                let viz = to_internal(dto_viz)?;
                run_range(st, ctx, &fresh, &viz, &req.session).await
            }
            done => done,
        };
    }
    let noun = if viz.viz_type == PIVOT_TYPE {
        "pivot"
    } else {
        "chart"
    };
    let (probe_tab, _) =
        effective_viz(&wb.doc, &viz).map_err(|e| viz_http(e, &Labels::new(noun, "", &[])))?;

    // The session is the source data tab's.
    let viewer = ctx.principal.user_id.0;
    let session = (!req.session.is_empty()).then_some(req.session.as_str());
    let (doc, mut pins, as_of) = match session {
        Some(token) => {
            let claims: SessionClaims = st
                .signer
                .validate(token, wb.id, &probe_tab.key, viewer, chrono::Utc::now())
                .map_err(session_error)?;
            let doc = st
                .session_version(ctx.workspace_id, wb.id, claims.ver)
                .await?
                .ok_or_else(|| domain(SheetsHttpError::SessionExpired))?;
            if !claims.matches_tab(&*find_tab(&doc, &probe_tab.key)?) {
                return Err(domain(SheetsHttpError::SessionExpired));
            }
            let as_of = claims.issued_at();
            (doc, claims.snaps, as_of)
        }
        None => (wb.doc.clone(), BTreeMap::new(), chrono::Utc::now()),
    };
    let source_tab = find_tab(&doc, &probe_tab.key)?.clone();
    let src = source::resolve(&st.db, &*st.pdp, ctx, data_source(&source_tab)?)
        .await
        .map_err(source_error)?;
    // Before describe and plan: no SQL is built for another engine.
    if src.engine != Engine::Trino {
        return Err(domain(SheetsHttpError::VizUnsupportedEngine));
    }
    // The engine, as the viewer, in one of their run slots: the describe is an engine round trip
    // too, and the plan (so the cache key) needs its columns, so the slot is taken before it and
    // held to the end. A cache hit therefore also counts as a run for the moment it takes.
    let vs = &st.sheets.viz;
    let _slot = vs
        .slot(viewer)
        .await
        .ok_or_else(|| domain(SheetsHttpError::TooManyRuns))?;
    // Without a session (a dashboard tile) the run reads what an open of the data tab would: the
    // refresh point's snapshot, or the latest when the engine no longer keeps it (S4 spec §4.4).
    let mut data_as_of = as_of;
    let mut at_open = false;
    if session.is_none() {
        let read =
            crate::refresh::point::read_without_session(st, ctx, wb.id, &doc, &source_tab, &src)
                .await?;
        if let Some((read, point_at)) = read {
            data_as_of = point_at.unwrap_or(as_of);
            pins = read.pins;
            at_open = true;
        }
    }
    let on = RunOn {
        doc: &doc,
        current: &wb.doc,
        viz: &viz,
        source_tab: &source_tab,
        src: &src,
        pins: &pins,
        session_as_of: session.map(|_| as_of),
        pinned: session.is_some() || at_open,
        max_rows: i64::from(settings.viz_max_rows),
        max_calc_columns,
    };
    let request = on.request(st, ctx).await;
    let (answer, _) = match on.recall(st, ctx, request.as_ref()).await {
        Some(hit) => hit,
        None => on.run(st, ctx, request).await?,
    };
    Ok(response(&answer, data_as_of))
}

/// An answer and when the engine gave it.
pub(crate) type Answer = (Arc<CachedViz>, std::time::Instant);

/// The pivot `viz` of a sheet, run as the viewer on `pins`: what the sheet's own formulas read,
/// chosen by the caller, who has checked the sheet's session (`session_as_of` is its open time)
/// and read access to the workbook. The source right, the masks, the slot and the caches are
/// those of [`run_loaded`].
///
/// `None`: not in the viewer's cache and `cache_only`, or no run slot was had by the task's
/// [`DEADLINE`]. `started` is set once the run holds its slot.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_with_pins(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &crate::dto::Workbook,
    viz: &SheetViz,
    pins: &BTreeMap<String, i64>,
    session_as_of: Option<chrono::DateTime<chrono::Utc>>,
    settings: &SheetsSettings,
    cache_only: bool,
    started: &std::sync::OnceLock<tokio::time::Instant>,
) -> SheetsResult<Option<(Answer, source::ResolvedSource)>> {
    let (source_tab, _) =
        effective_viz(&wb.doc, viz).map_err(|e| viz_http(e, &Labels::new("pivot", "", &[])))?;
    let src = source::resolve(&st.db, &*st.pdp, ctx, data_source(&source_tab)?)
        .await
        .map_err(source_error)?;
    if src.engine != Engine::Trino {
        return Err(domain(SheetsHttpError::VizUnsupportedEngine));
    }
    let on = RunOn {
        doc: &wb.doc,
        current: &wb.doc,
        viz,
        source_tab: &source_tab,
        src: &src,
        pins,
        session_as_of,
        pinned: session_as_of.is_some() || !pins.is_empty(),
        max_rows: i64::from(settings.viz_max_rows),
        max_calc_columns: settings.max_calc_columns,
    };
    let request = on.request(st, ctx).await;
    if let Some(hit) = on.recall(st, ctx, request.as_ref()).await {
        return Ok(Some((hit, src)));
    }
    if cache_only {
        return Ok(None);
    }
    let Some(_slot) = st.sheets.viz.slot(ctx.principal.user_id.0).await else {
        return Ok(None);
    };
    let _ = started.set(tokio::time::Instant::now());
    let answer = on.run(st, ctx, request).await?;
    Ok(Some((answer, src)))
}

/// One run whose source resolved for the viewer and whose snapshots are chosen.
struct RunOn<'a> {
    /// The document the source tab is read from, and the one with the current vizs.
    doc: &'a WorkbookDoc,
    current: &'a WorkbookDoc,
    viz: &'a SheetViz,
    source_tab: &'a SheetTab,
    src: &'a source::ResolvedSource,
    pins: &'a BTreeMap<String, i64>,
    session_as_of: Option<chrono::DateTime<chrono::Utc>>,
    /// Lookup tables are read at `pins` too, not live.
    pinned: bool,
    /// `sheets.viz_max_rows` (spec §7.4): every caller of the run passes it.
    max_rows: i64,
    max_calc_columns: usize,
}

/// A re-run's key and the lookup tables as they resolve for the viewer now ([`RunOn::request`]).
type Request = (VizKey, Vec<(String, source::ResolvedSource)>);

impl RunOn<'_> {
    fn noun(&self) -> &'static str {
        if self.viz.viz_type == PIVOT_TYPE {
            "pivot"
        } else {
            "chart"
        }
    }

    /// The viewer's cached answer of this very run, when it is still theirs to see.
    async fn recall(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        request: Option<&Request>,
    ) -> Option<Answer> {
        let (rk, resolved) = request?;
        let vs = &st.sheets.viz;
        let entry = vs.index.get(rk)?;
        // The probe's mask flags, the source's and each lookup table's, re-read now: a mask
        // that changed is not served.
        if !flags_unchanged(st, ctx, self.src, resolved, &entry).await {
            return None;
        }
        vs.cache.get_at(&entry.key)
    }

    /// Asks the engine as the viewer. The caller holds one of their run slots.
    async fn run(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        request: Option<Request>,
    ) -> SheetsResult<Answer> {
        let vs = &st.sheets.viz;
        let viewer = ctx.principal.user_id.0;
        let noun = self.noun();
        let Self {
            doc,
            current,
            viz,
            source_tab,
            src,
            pins,
            max_rows,
            ..
        } = *self;
        let request_key = request.map(|(rk, _)| rk);

        let engine_columns = describe(st, ctx, src, pins).await?;
        let names: Vec<String> = engine_columns.iter().map(|c| c.name.clone()).collect();
        let masked = crate::mask::flags(&st.db.pool, ctx, src, &names).await;
        let lookup_pins = if self.pinned {
            LookupPins::Session(pins)
        } else {
            LookupPins::Current
        };
        let lookups = calc_lookups(st, ctx, doc, source_tab, true, lookup_pins).await;
        let calc = calc_plan(
            source_tab,
            src,
            pins,
            &engine_columns,
            &lookups,
            calc::now_for(self.session_as_of, chrono::Utc::now()),
            self.max_calc_columns,
        );
        let columns = calc.open_columns(source_tab, &masked, &lookups);
        let lookup_flags: Vec<LookupFlags> = lookups
            .iter()
            .map(|l| LookupFlags {
                name: l.name.clone(),
                tab_key: l.tab_key.clone(),
                columns: l.columns.iter().map(|c| c.name.clone()).collect(),
                masked: l.masked.clone(),
            })
            .collect();
        let labels = Labels::new(noun, &source_tab.name, &columns).with_titles(
            source_tab.columns.iter().filter_map(|c| {
                c.label
                    .clone()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| (c.id.clone(), l))
            }),
        );
        let (_, eff) = effective_viz(&doc_with_current_viz(doc, current), viz)
            .map_err(|e| viz_http(e, &labels))?;
        let vp = plan(&VizInput {
            calc: &calc,
            columns: &columns,
            viz: &eff,
            max_rows,
        })
        .map_err(|e| viz_http(e, &labels))?;

        let key = VizKey {
            viewer,
            workspace: ctx.workspace_id.0,
            database: src.database_id,
            pins: hex::encode(Sha256::digest(format!("{pins:?}").as_bytes())),
            // The viewer's mask flags (the source's, and each lookup table's through the
            // calculated columns that read it) feed the `masked` warning and `masked_fields`, not
            // the SQL: they are part of the answer, so of its key.
            fingerprint: format!(
                "{}|masked:{masked:?}|lookups:{:?}",
                vp.fingerprint,
                lookup_flags
                    .iter()
                    .map(|l| (&l.name, &l.masked))
                    .collect::<Vec<_>>()
            ),
        };
        let index = |key: &VizKey| {
            if let Some(rk) = request_key.clone() {
                vs.index.put(
                    rk,
                    RunEntry {
                        key: key.clone(),
                        columns: names.clone(),
                        masked: masked.clone(),
                        lookups: lookup_flags.clone(),
                    },
                );
            }
        };
        if let Some(hit) = vs.cache.get_at(&key) {
            index(&key);
            return Ok(hit);
        }

        // The engine stops the query at `Limits::timeout` too; dropping the future frees the client.
        let timeout = engine_timeout(vs);
        let ran = tokio::time::timeout(
            timeout,
            st.exec.execute_viz_as(
                ctx.workspace_id.0,
                src.database_id,
                ctx.principal.user_id,
                &vp.sql,
                &vp.params,
                Limits {
                    max_rows: vp.row_limit as usize,
                    timeout,
                },
            ),
        )
        .await
        .map_err(|_| domain(SheetsHttpError::VizTimeout))?
        .map_err(|e: Error| viz_engine_error(e, src, noun))?;

        let result_columns: Vec<VizColumn> = ran
            .columns
            .iter()
            .map(|c| VizColumn {
                name: c.name.clone(),
                ty: c.ty.clone(),
            })
            .collect();
        let mut rows = ran.rows;
        // Spec §4.3 step 6. `row_limit` is `max_rows + 1` capped at Explore's ceiling, so a result
        // of exactly the ceiling cannot be told from a cut one: it counts as cut.
        let truncated = ran.truncated || rows.len() as i64 >= vp.row_limit;
        rows.truncate(max_rows as usize);
        zero_negative_zeros(&mut rows);

        let mut warnings: Vec<VizWarning> = Vec::new();
        let detail = detail_rows(&result_columns, &rows);
        for (field, alias) in &vp.error_probes {
            let Some(at) = result_columns.iter().position(|c| &c.name == alias) else {
                continue;
            };
            let count: u64 = detail.iter().map(|r| r.get(at).map_or(0, count_of)).sum();
            if count > 0 {
                let label = labels.label(field);
                let message = if count == 1 {
                    format!("1 row of {label} has an error and is left out")
                } else {
                    format!("{count} rows of {label} have errors and are left out")
                };
                warnings.push(VizWarning {
                    code: VizWarningCode::CalcErrors,
                    message,
                    field: Some(field.clone()),
                    count: Some(count),
                });
            }
        }
        let masked_fields = masked_used(used_fields(&eff), &columns);
        if !masked_fields.is_empty() {
            warnings.push(VizWarning {
                code: VizWarningCode::Masked,
                message: "Some values are masked for you".into(),
                field: None,
                count: None,
            });
        }
        if truncated {
            warnings.push(VizWarning {
                code: VizWarningCode::TooManyRows,
                message: format!(
                    "This {noun} has more than {} rows. Add a filter or remove a field.",
                    thousands(max_rows)
                ),
                field: None,
                count: None,
            });
        }
        let answer = CachedViz {
            columns: result_columns,
            rows,
            truncated,
            warnings,
            masked_fields,
        };
        let out = vs.cache.put(key.clone(), answer);
        index(&key);
        Ok(out)
    }

    /// The key of a re-run in [`RunIndex`]: everything its answer depends on that is known without
    /// the engine (see the module doc), and the lookup tables as they resolve for the viewer now
    /// (by tab key), whose mask flags a hit re-reads. `None` when that is not everything: formulas
    /// without a session (the clock, the lookups' live snapshots), or a viz that does not resolve.
    async fn request(&self, st: &SheetsApiState, ctx: &WorkspaceContext) -> Option<Request> {
        let i = self;
        let calculated = !i.source_tab.calculated.is_empty();
        if calculated && i.session_as_of.is_none() {
            return None;
        }
        let (_, mut eff) = effective_viz(&doc_with_current_viz(i.doc, i.current), i.viz).ok()?;
        // Which groups are closed changes the picture, never the answer.
        if let Some(s) = eff.params.settings.as_object_mut() {
            use crate::sheet::pivot_ops::{COLLAPSED, COLLAPSED_LABELS};
            s.retain(|k, _| k != COLLAPSED && k != COLLAPSED_LABELS);
        }
        // Each lookup as it resolves for the viewer now: a lookup they lost changes the answer.
        let resolved: Vec<(String, source::ResolvedSource)> = if calculated {
            lookup_sources(st, ctx, i.doc, i.source_tab)
                .await
                .into_iter()
                .map(|(tab, src)| (tab.key.clone(), src))
                .collect()
        } else {
            Vec::new()
        };
        let lookups: Vec<String> = resolved
            .iter()
            .map(|(key, src)| format!("{key}|{}|{}", src.database_id, src.from_clause(i.pins)))
            .collect();
        let input = serde_json::json!({
            "source_tab": i.source_tab,
            "viz": serde_json::to_value(&eff).ok()?,
            "from": i.src.from_clause(i.pins),
            "lookups": lookups,
            "now": if calculated { i.session_as_of.map(|t| t.timestamp_micros()) } else { None },
            "max_rows": i.max_rows,
            "max_calc_columns": i.max_calc_columns,
        });
        let key = VizKey {
            viewer: ctx.principal.user_id.0,
            workspace: ctx.workspace_id.0,
            database: i.src.database_id,
            pins: hex::encode(Sha256::digest(format!("{:?}", i.pins).as_bytes())),
            fingerprint: format!(
                "request:{}",
                hex::encode(Sha256::digest(input.to_string().as_bytes()))
            ),
        };
        Some((key, resolved))
    }
}

/// An engine failure of a viz run: a resource refusal is `422 viz_too_heavy` with its fixed
/// sentence for the tab's `noun` (the engine's words go to the log only); anything else as
/// every Sheets read.
fn viz_engine_error(
    e: Error,
    src: &source::ResolvedSource,
    noun: &'static str,
) -> ApiError<SheetsHttpError> {
    if egret_query_api::ExecFailure::kind_of(&e)
        == Some(egret_query_api::ExecFailureKind::ResourceExhausted)
    {
        tracing::info!(error = %e, "sheets viz refused by an engine resource limit");
        return domain(SheetsHttpError::VizTooHeavy(noun));
    }
    scrubbed_engine_error(e, src)
}

/// Whether the mask flags a [`RunEntry`] was stored with still hold for the viewer: the source's
/// for the probed columns, and each lookup table's for its probed columns, read from the
/// database now. A lookup the entry read that no longer resolves for the viewer is a change
/// (the request key holds the resolved lookups too, so this is belt and braces).
async fn flags_unchanged(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &source::ResolvedSource,
    resolved: &[(String, source::ResolvedSource)],
    entry: &RunEntry,
) -> bool {
    if crate::mask::flags(&st.db.pool, ctx, src, &entry.columns).await != entry.masked {
        return false;
    }
    for l in &entry.lookups {
        let Some((_, lsrc)) = resolved.iter().find(|(key, _)| key == &l.tab_key) else {
            return false;
        };
        if crate::mask::flags(&st.db.pool, ctx, lsrc, &l.columns).await != l.masked {
            return false;
        }
    }
    true
}

/// A chart on a sheet-tab range (spec §6.4, S3-11): the viewer's own model, under the S2 sheet
/// session of the range's tab (B4's `open` issues it), aggregated in Rust. No engine call, and
/// nothing is cached here but the model the S2 routes already cache per viewer and session.
async fn run_range(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &crate::dto::Workbook,
    viz: &SheetViz,
    session: &str,
) -> SheetsResult<VizRunResponse> {
    let raw = viz.source.range.clone().unwrap_or_default();
    let src: RangeSource = serde_json::from_value(raw).map_err(|e| {
        ValidationError::new("viz.source.range", format!("the range cannot be read: {e}"))
    })?;
    let mut labels = Labels::new("chart", "", &[]);
    if src.gone {
        return Err(viz_http(VizError::CellsGone, &labels));
    }
    let Some(sheet) = wb
        .doc
        .tabs
        .iter()
        .find(|t| t.key == src.tab && t.kind == TabKind::Sheet)
    else {
        return Err(viz_http(VizError::SourceMissing, &labels));
    };
    labels.tab = sheet.name.clone();
    check_range(&src.range).map_err(|e| viz_http(e, &labels))?;

    let session = (!session.is_empty()).then_some(session);
    let (pins, issued_at) = check_session(st, ctx, wb, &src.tab, session)?;
    let viewer = ctx.principal.user_id.0;
    let pins = crate::lift_engine::read_pins(st, ctx, wb, pins).await?;
    // Before the slot: the pivots under the range take slots of their own, and a chart that held
    // one while it waited for them could wait for itself.
    let want = Want::new(&src.tab, Wait::UpTo(engine_timeout(&st.sheets.viz)));
    let pivots = crate::pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await?;
    let _slot = st
        .sheets
        .viz
        .slot(viewer)
        .await
        .ok_or_else(|| domain(SheetsHttpError::TooManyRuns))?;
    // The same key as the S2 cell routes: per workbook revision, viewer and session.
    let key = CacheKey::new(wb.id, wb.rev, viewer, session, &pins);
    let read = src.clone();
    let of_pivots = pivots.clone();
    let (model, table, gap) = with_model(
        st,
        ctx,
        wb,
        &key,
        &pins,
        issued_at,
        pivots,
        move |m, placed| {
            let t = range_table(&m, &read);
            let gap = of_pivots.gap(&m, &placed, &read.tab, &read.range);
            Ok((m, t, gap))
        },
    )
    .await?;
    st.sheets.cache.put(key, model);
    let table = table.ok_or_else(|| {
        ApiError::from(Error::Internal(anyhow::anyhow!(
            "range chart: sheet tab is not in the model"
        )))
    })?;
    // A pivot without a result leaves its cells blank: the chart would miss a field or draw what is
    // left, and the user would be told to remove the field from a good chart.
    let unavailable = |g: PivotGap| domain(SheetsHttpError::PivotUnavailable(Box::new(g)));
    let empty = match gap {
        Some(g) if g.state != PivotState::Empty => return Err(unavailable(g)),
        gap => gap,
    };
    let answer = aggregate(&table, viz, DEFAULT_MAX_ROWS).map_err(|e| match (&e, empty) {
        (VizError::FieldMissing(_), Some(g)) => unavailable(g),
        _ => viz_http(e, &labels),
    })?;
    Ok(VizRunResponse {
        columns: answer.columns,
        rows: answer.rows,
        truncated: answer.truncated,
        warnings: answer.warnings,
        masked_fields: Vec::new(),
        data_as_of: issued_at.unwrap_or_else(chrono::Utc::now),
    })
}

/// The doc whose tabs answer a chart's pivot: the session's version for the data tab (its
/// columns and calculated columns), with the current doc's pivot and chart definitions.
fn doc_with_current_viz(session_doc: &WorkbookDoc, current: &WorkbookDoc) -> WorkbookDoc {
    use crate::dto::SheetObject;
    let is_viz = |o: &SheetObject| !matches!(o, SheetObject::Table { .. });
    // Every current pivot/chart, as a schema-1 tab or as a schema-2 object.
    let mut ids: Vec<&str> = Vec::new();
    for t in &current.tabs {
        if matches!(t.kind, TabKind::Pivot | TabKind::Chart) {
            ids.push(&t.key);
        }
        ids.extend(t.objects.iter().filter(|o| is_viz(o)).map(|o| o.id()));
    }
    // The session's copies of those go, whichever shape they were stored in.
    let mut doc = session_doc.clone();
    doc.tabs.retain(|t| {
        !(matches!(t.kind, TabKind::Pivot | TabKind::Chart) && ids.contains(&t.key.as_str()))
    });
    for t in &mut doc.tabs {
        t.objects.retain(|o| !(is_viz(o) && ids.contains(&o.id())));
    }
    // The current ones come in, each on its own host (created when the session lacks it).
    for t in &current.tabs {
        if matches!(t.kind, TabKind::Pivot | TabKind::Chart) {
            doc.tabs.push(t.clone());
        }
        let vizs: Vec<SheetObject> = t.objects.iter().filter(|o| is_viz(o)).cloned().collect();
        if vizs.is_empty() {
            continue;
        }
        match doc.tabs.iter_mut().find(|h| h.key == t.key) {
            Some(host) => host.objects.extend(vizs),
            None => {
                let mut host = t.clone();
                host.objects = vizs;
                doc.tabs.push(host);
            }
        }
    }
    doc
}

fn response(c: &CachedViz, as_of: chrono::DateTime<chrono::Utc>) -> VizRunResponse {
    VizRunResponse {
        columns: c.columns.clone(),
        rows: c.rows.clone(),
        truncated: c.truncated,
        warnings: c.warnings.clone(),
        masked_fields: c.masked_fields.clone(),
        data_as_of: as_of,
    }
}

/// The fields a viz uses whose values the viewer sees masked (`masked == Some(true)`).
/// `None` (unknown) never raises the warning: only a confirmed mask does.
fn masked_used(used: Vec<String>, columns: &[crate::dto::ColumnMeta]) -> Vec<String> {
    used.into_iter()
        .filter(|f| columns.iter().any(|c| &c.id == f && c.masked == Some(true)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{ColumnMeta, ColumnType};

    fn col(id: &str, masked: Option<bool>) -> ColumnMeta {
        ColumnMeta {
            id: id.into(),
            title: id.into(),
            ty: ColumnType::S,
            key: false,
            masked,
            calc: false,
            formula: None,
            error: None,
        }
    }

    #[test]
    fn only_a_confirmed_mask_on_a_used_field_counts() {
        let cols = vec![
            col("email", Some(true)),
            col("name", Some(false)),
            col("note", None),
            col("other", Some(true)),
        ];
        let used = vec!["email".into(), "name".into(), "note".into()];
        assert_eq!(masked_used(used, &cols), vec!["email".to_string()]);
    }

    // ── a session's version and the current document in two schemas (G2) ──────────────────

    const ALL_KINDS: &str = include_str!("../../tests/fixtures/g2/upgrade_all_kinds.in.json");

    /// The all-kinds fixture (data `t1`, pivot `t2`, chart `t3` on that pivot) with the pivot
    /// filtered to one region when `north_only`, as a schema-1 document.
    fn v1(north_only: bool) -> WorkbookDoc {
        let mut v: serde_json::Value = serde_json::from_str(ALL_KINDS).unwrap();
        if north_only {
            v["tabs"][2]["viz"]["filters"] =
                serde_json::json!([{ "column": "region", "op": "eq", "values": ["north"] }]);
        }
        crate::doc::parse(v).expect("valid schema 1")
    }

    fn chart_viz(doc: &WorkbookDoc) -> SheetViz {
        let v = crate::doc::resolve_viz(doc, "t3").expect("the chart").1;
        serde_json::from_value(serde_json::to_value(v).unwrap()).expect("the viz reads back")
    }

    /// The filters the chart `t3` would run with, over `session` merged with `current`.
    fn eff_filters(session: &WorkbookDoc, current: &WorkbookDoc) -> usize {
        let merged = doc_with_current_viz(session, current);
        effective_viz(&merged, &chart_viz(current))
            .expect("the chart resolves")
            .1
            .filters
            .len()
    }

    #[test]
    fn a_schema_1_session_version_takes_the_current_schema_2_pivot() {
        let session = v1(false);
        let current = crate::doc::upgrade(v1(true));
        assert_eq!(current.schema, 2);
        assert_eq!(eff_filters(&session, &current), 1, "the pivot as saved now");
    }

    #[test]
    fn a_schema_2_session_version_takes_the_current_schema_1_pivot() {
        // The switch went back to 1: the version a session names was stored as schema 2.
        let session = crate::doc::upgrade(v1(false));
        let current = v1(true);
        assert_eq!(eff_filters(&session, &current), 1, "the pivot as saved now");
    }

    #[test]
    fn a_schema_2_session_version_takes_the_current_schema_2_pivot() {
        let session = crate::doc::upgrade(v1(false));
        let current = crate::doc::upgrade(v1(true));
        assert_eq!(eff_filters(&session, &current), 1);
        // And the merge keeps the session's data tab: the source still resolves.
        let merged = doc_with_current_viz(&session, &current);
        assert!(crate::doc::resolve_source(&merged, "t1").is_some());
    }

    #[test]
    fn the_merge_does_not_duplicate_the_current_vizs() {
        let session = crate::doc::upgrade(v1(false));
        let current = crate::doc::upgrade(v1(true));
        let merged = doc_with_current_viz(&session, &current);
        let ids: Vec<&str> = merged
            .tabs
            .iter()
            .flat_map(|t| t.objects.iter())
            .map(|o| o.id())
            .collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids.len(), sorted.len(), "{ids:?}");
    }
}
