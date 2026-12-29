//! Pivots shown as cells of a sheet (G4 T5): who computes them, when, and where they fit.
//!
//! # One viewer's numbers never reach another
//!
//! * A result is asked as the requester, or comes from the viz caches, whose keys start with the
//!   viewer ([`crate::viz::cache::VizKey`]). The source right and the mask flags are checked again
//!   on every request, a cached answer's too.
//! * It is held by a [`PreparedPivots`] of one request and by the requester's own sheet model
//!   (keyed by viewer, [`crate::sheet::cache::CacheKey`]). Neither is stored, and what a request
//!   does not prepare anew leaves the model.
//! * [`ExtentMemo`] keeps sizes only, per viewer. [`PivotMemory`] also keeps which sheets the
//!   stored formulas point at, which is the document's and the same for every reader.
//! * A model is not served 60 s after the engine gave the oldest result in it, and a result carries
//!   the time the *engine* answered, not the time a cache was read: the two spans never add up.
//!
//! # Order
//!
//! [`prepare`] runs the SQL before the request takes an evaluation permit, so neither a slow
//! engine nor the wait for a run slot counts against the evaluation time cap, and no viewer holds
//! the workbook's permit while their SQL runs. [`PreparedPivots::place`] is pure and runs with the
//! model. `routes_cells::with_model` takes the prepared pivots, so no caller can forget them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use futures_util::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::dto::{
    self, Anchor, CellRange, PivotExtent, PivotState, PivotToggleCell, PivotView, SheetObject,
    SheetTab, VizRunResponse, VizWarningCode, Workbook, WorkbookDoc,
};
use crate::refresh::point::OpenAt;
use crate::routes_workbook::{viz_too_heavy, SheetsApiState, SheetsHttpError, SheetsResult};
use crate::sheet::content::{Grid, MAX_COLS, MAX_ROWS};
use crate::sheet::model::{fold_tab_name, SheetModel};
use crate::sheet::objects::{a1_range, footprint};
use crate::sheet::overlay::{Overlay, OverlayOutcome, NOT_AVAILABLE, SPILL};
use crate::sheet::pivot_ops::{self, CollapseKeys, Pivots, Seen};
use crate::sheet::unknown::{Reach, Unknown};
use crate::source::ResolvedSource;
use crate::viz::cache::{CachedViz, Clock};
use crate::viz::layout::{
    columns_by_definition, layout, DrillCell, LayoutError, LayoutInput, PivotLayout,
    MAX_PIVOT_CELLS,
};
use crate::viz::run::{effective_viz, run_with_pins, to_internal, Answer, DEADLINE};
use crate::viz::{Labels, SheetViz, VizError};

/// How long `cells` and `cells/read` wait for a pivot that is not in the viewer's cache.
pub const EDIT_WAIT: Duration = Duration::from_secs(2);
/// Pivots of one request at the engine at once. A viewer has 4 run slots, of which waiting runs
/// (these and dashboard tiles) hold at most 3: one request takes two of them at most, so the
/// viewer's tiles and their editor always have one each.
const PIVOTS_AT_ONCE: usize = 2;
/// Pivots looked up in the caches at once; each lookup reads the database only.
const LOOKUPS_AT_ONCE: usize = 4;
/// A run cut this much before its own time limit by the end of its request, because it began
/// late, says nothing about the pivot: it stays pending.
const FULL_BUDGET_SLACK: Duration = Duration::from_secs(1);

pub(crate) const TOO_MANY: &str = "Too many cells; add a filter";
const FAILED: &str = "This pivot could not be calculated. Try again later.";

// ── What is remembered between requests ─────────────────────────────────────

/// Whose size it is, and of what.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtentKey {
    pub viewer: Uuid,
    pub workbook: Uuid,
    pub pivot: String,
    /// [`viz_hash`] of the pivot's definition.
    pub viz: String,
}

/// The size a viewer last saw a pivot at, for the overlap rules of an edit that comes after the
/// result itself expired. Sizes only, in memory, for an hour.
pub struct ExtentMemo {
    cap: usize,
    ttl: Duration,
    now: Clock,
    inner: Mutex<HashMap<ExtentKey, (PivotExtent, Instant)>>,
}

impl Default for ExtentMemo {
    fn default() -> Self {
        Self::new(10_000, Arc::new(Instant::now))
    }
}

impl ExtentMemo {
    pub fn new(cap: usize, now: Clock) -> Self {
        Self {
            cap: cap.max(1),
            ttl: Duration::from_secs(60 * 60),
            now,
            inner: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ExtentKey, (PivotExtent, Instant)>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn get(&self, key: &ExtentKey) -> Option<PivotExtent> {
        let now = (self.now)();
        let g = self.lock();
        let (extent, at) = g.get(key)?;
        (now.saturating_duration_since(*at) < self.ttl).then_some(*extent)
    }

    pub fn put(&self, key: ExtentKey, extent: PivotExtent) {
        let now = (self.now)();
        let mut g = self.lock();
        if g.len() >= self.cap && !g.contains_key(&key) {
            g.retain(|_, (_, at)| now.saturating_duration_since(*at) < self.ttl);
            if g.len() >= self.cap {
                // A tenth at once, so a full memo is not sorted on every put.
                let mut ages: Vec<Instant> = g.values().map(|(_, at)| *at).collect();
                ages.sort_unstable();
                let oldest = ages[self.cap / 10];
                g.retain(|_, (_, at)| *at > oldest);
            }
        }
        g.insert(key, (extent, now));
    }

    pub fn forget(&self, key: &ExtentKey) {
        self.lock().remove(key);
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Sheet key → the keys of the other sheets its formulas point at.
pub(crate) type SheetRefs = BTreeMap<String, BTreeSet<String>>;

/// What is kept of pivots between requests (`VizService::pivots`): no value and no label.
#[derive(Default)]
pub struct PivotMemory {
    pub extents: ExtentMemo,
    /// Not of pivots, but kept as long and by the same clock: the tables beside them.
    pub described: crate::describe_cache::DescribeCache,
    now: Option<Clock>,
    /// By workbook, the latest rev read. From the stored formulas alone, so shared by its readers.
    refs: Mutex<HashMap<Uuid, (i64, Arc<SheetRefs>)>>,
}

impl PivotMemory {
    const MAX_BOOKS: usize = 1_000;

    pub fn with_clock(now: Clock) -> Self {
        Self {
            extents: ExtentMemo::new(10_000, now.clone()),
            described: crate::describe_cache::DescribeCache::with_clock(now.clone()),
            now: Some(now),
            refs: Mutex::default(),
        }
    }

    fn now(&self) -> Instant {
        self.now.as_ref().map_or_else(Instant::now, |c| c())
    }

    fn refs(&self, workbook: Uuid, rev: i64) -> Option<Arc<SheetRefs>> {
        let g = self.refs.lock().unwrap_or_else(|p| p.into_inner());
        g.get(&workbook)
            .filter(|(r, _)| *r == rev)
            .map(|(_, x)| x.clone())
    }

    pub(crate) fn remember_refs(&self, workbook: Uuid, rev: i64, refs: Arc<SheetRefs>) {
        let mut g = self.refs.lock().unwrap_or_else(|p| p.into_inner());
        if g.len() >= Self::MAX_BOOKS && !g.contains_key(&workbook) {
            g.clear();
        }
        g.insert(workbook, (rev, refs));
    }
}

/// The definition of a pivot, hashed whatever order its keys are in: the database stores them in
/// an order of its own, so a pivot just edited and the same one read back differ in it.
pub fn viz_hash(viz: &dto::SheetViz) -> String {
    fn sorted(v: Value) -> Value {
        match v {
            Value::Object(o) => {
                let by_key: BTreeMap<String, Value> =
                    o.into_iter().map(|(k, v)| (k, sorted(v))).collect();
                Value::Object(by_key.into_iter().collect())
            }
            Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
            v => v,
        }
    }
    let json = sorted(serde_json::to_value(viz).unwrap_or_default());
    hex::encode(&Sha256::digest(json.to_string().as_bytes())[..16])
}

// ── Which pivots a sheet needs ──────────────────────────────────────────────

/// Which sheets the formulas of each sheet point at. `sheets` is (key, name, grid).
pub(crate) fn sheet_refs<'a>(
    sheets: impl Iterator<Item = (&'a str, &'a str, &'a Grid)> + Clone,
) -> SheetRefs {
    let names: Vec<(String, &str)> = sheets
        .clone()
        .map(|(key, name, _)| (fold_tab_name(name), key))
        .collect();
    let mut out = SheetRefs::new();
    for (key, _, grid) in sheets {
        let mut to = BTreeSet::new();
        for cell in grid.cells.values() {
            named_sheets(&cell.input, &names, &mut to);
        }
        out.insert(key.to_string(), to);
    }
    out
}

fn named_sheets(input: &str, names: &[(String, &str)], out: &mut BTreeSet<String>) {
    let formula = crate::sheet::shift::as_formula(input).filter(|f| f.contains('!'));
    let Some(formula) = formula else { return };
    for (sheet, _) in crate::sheet::shift::refs(&formula) {
        let Some(sheet) = sheet.map(|s| fold_tab_name(&s)) else {
            continue;
        };
        for (_, key) in names.iter().filter(|(n, _)| *n == sheet) {
            out.insert(key.to_string());
        }
    }
}

/// `tab` and every sheet its numbers may come from, however many steps away.
pub(crate) fn reaches(refs: &SheetRefs, tab: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::from([tab.to_string()]);
    let mut todo = vec![tab.to_string()];
    while let Some(t) = todo.pop() {
        for next in refs.get(&t).into_iter().flatten() {
            if out.insert(next.clone()) {
                todo.push(next.clone());
            }
        }
    }
    out
}

/// The sheets the formulas an edit brings point at, and those it copies values from.
pub(crate) fn sheets_of_ops(ops: &[dto::CellOp], doc: &WorkbookDoc) -> BTreeSet<String> {
    fn strings(v: &Value, f: &mut dyn FnMut(&str)) {
        match v {
            Value::String(s) => f(s),
            Value::Array(a) => a.iter().for_each(|x| strings(x, f)),
            Value::Object(o) => o.values().for_each(|x| strings(x, f)),
            _ => {}
        }
    }
    let names: Vec<(String, &str)> = doc
        .tabs
        .iter()
        .map(|t| (fold_tab_name(&t.name), t.key.as_str()))
        .collect();
    let mut out: BTreeSet<String> = crate::sheet::ops::value_sources(ops)
        .into_iter()
        .map(|(tab, _)| tab)
        .collect();
    for op in ops {
        if let dto::CellOp::Copy { src, .. } = op {
            out.insert(src.tab.clone());
        }
    }
    let json = serde_json::to_value(ops).unwrap_or_default();
    strings(&json, &mut |s| named_sheets(s, &names, &mut out));
    out
}

fn pivots(tabs: &[SheetTab]) -> impl Iterator<Item = (&SheetTab, &SheetObject, &dto::SheetViz)> {
    tabs.iter().flat_map(|t| {
        t.objects.iter().filter_map(move |o| match o {
            SheetObject::Pivot { viz, .. } => Some((t, o, viz)),
            _ => None,
        })
    })
}

/// Whether sheet `tab` shows a pivot, or a formula may read one on another sheet.
pub(crate) fn has_pivots(doc: &WorkbookDoc) -> bool {
    pivots(&doc.tabs).next().is_some()
}

// ── Running ─────────────────────────────────────────────────────────────────

/// How long a request waits for pivots its viewer has no cached result of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    CacheOnly,
    UpTo(Duration),
    /// `VizService::pivot_budget`.
    Full,
}

/// What a request reads of a workbook.
pub(crate) struct Want<'a> {
    pub tab: &'a str,
    /// Sheets read besides `tab` and those the stored formulas point at.
    pub also: BTreeSet<String>,
    /// Only these pivots may wait for the engine; `None`: every needed one.
    pub only: Option<&'a [String]>,
    pub wait: Wait,
}

impl<'a> Want<'a> {
    pub fn new(tab: &'a str, wait: Wait) -> Self {
        Self {
            tab,
            also: BTreeSet::new(),
            only: None,
            wait,
        }
    }
}

#[derive(Clone)]
enum Run {
    /// Nothing to compute: no value field, or nothing to group by.
    Empty,
    Pending,
    Failed {
        code: &'static str,
        message: String,
    },
    Answered(Arc<Answered>),
}

struct Answered {
    pivot: String,
    keys: CollapseKeys,
    viz: SheetViz,
    result: Arc<CachedViz>,
    /// When the engine answered.
    at: Instant,
    data_as_of: DateTime<Utc>,
    laid: OnceLock<Result<PivotLayout, LayoutError>>,
}

impl Answered {
    fn layout(&self) -> &Result<PivotLayout, LayoutError> {
        self.laid.get_or_init(|| {
            let r = &self.result;
            let result = VizRunResponse {
                columns: r.columns.clone(),
                rows: r.rows.clone(),
                truncated: r.truncated,
                warnings: Vec::new(),
                masked_fields: Vec::new(),
                data_as_of: self.data_as_of,
            };
            // The browser's keys of the groups shown collapsed (`JSON.stringify(path)`).
            let settings = &self.viz.params.settings;
            let list = |setting: &str| -> BTreeSet<&str> {
                let list = settings.get(setting).and_then(Value::as_array);
                list.into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect()
            };
            let closed = list(pivot_ops::COLLAPSED_LABELS);
            let hashed = list(pivot_ops::COLLAPSED);
            let collapsed = |path: &[Value]| {
                (!closed.is_empty()
                    && serde_json::to_string(path).is_ok_and(|k| closed.contains(k.as_str())))
                    || (!hashed.is_empty()
                        && hashed.contains(self.keys.of(&self.pivot, path).as_str()))
            };
            layout(
                &LayoutInput {
                    viz: &self.viz,
                    result: &result,
                    collapsed: &collapsed,
                },
                MAX_PIVOT_CELLS,
            )
        })
    }

    /// The keys of the groups in this result that `viz` closes by label.
    fn by_label(&self, viz: &dto::SheetViz) -> BTreeSet<String> {
        if !pivot_ops::has_labels(viz) {
            return BTreeSet::new();
        }
        let r = &self.result;
        let found = std::cell::RefCell::new(BTreeSet::new());
        let settings = &self.viz.params.settings;
        let labels = settings.get(pivot_ops::COLLAPSED_LABELS);
        let labels: BTreeSet<&str> = labels
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        // Every group is looked at when none is closed; nothing is laid out at a limit of 0.
        let look = |path: &[Value]| {
            if serde_json::to_string(path).is_ok_and(|p| labels.contains(p.as_str())) {
                found.borrow_mut().insert(self.keys.of(&self.pivot, path));
            }
            false
        };
        let result = VizRunResponse {
            columns: r.columns.clone(),
            rows: r.rows.clone(),
            truncated: r.truncated,
            warnings: Vec::new(),
            masked_fields: Vec::new(),
            data_as_of: self.data_as_of,
        };
        let input = LayoutInput {
            viz: &self.viz,
            result: &result,
            collapsed: &look,
        };
        let _ = layout(&input, 0);
        found.into_inner()
    }
}

/// The rule of `viz::layout`: no value field, or nothing to group by.
fn not_run(viz: &dto::SheetViz) -> Run {
    let none = |zone: &str| {
        let fields = viz.params.pointer(&format!("/spec/{zone}"));
        fields.and_then(Value::as_array).is_none_or(Vec::is_empty)
    };
    if none("metrics") || (none("dimensions") && none("columns")) {
        Run::Empty
    } else {
        Run::Pending
    }
}

/// What the names of a pivot's row groups come from, for their keys: the source as it resolves and
/// the row fields, and for a calculated one every definition of the workbook it could read.
fn names_from(doc: &WorkbookDoc, viz: &dto::SheetViz, src: &ResolvedSource) -> String {
    let rows: Vec<Value> = viz
        .params
        .pointer("/settings/pivot.rows")
        .or_else(|| viz.params.pointer("/spec/dimensions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let calculated = reads(doc, viz).is_some_and(|(t, _)| {
        let mut ids = t.calculated.iter().map(|c| c.id.as_str());
        ids.any(|id| rows.iter().any(|r| r == id))
    });
    let tables: Vec<Value> = crate::doc::data_sources(doc)
        .iter()
        .filter(|_| calculated)
        .map(|t| serde_json::json!([t.key, t.name, t.source, t.calculated]))
        .collect();
    let from = src.from_clause(&BTreeMap::new());
    serde_json::json!([src.database_id, from, rows, tables]).to_string()
}

/// What a pivot is computed from: its source as a data tab and the viz as the engine answers it.
fn reads(doc: &WorkbookDoc, viz: &dto::SheetViz) -> Option<(SheetTab, SheetViz)> {
    effective_viz(doc, &to_internal(viz).ok()?).ok()
}

/// The size `viewer` saw a pivot of `workbook` at within the hour.
fn remembered(memory: Arc<PivotMemory>, viewer: Uuid, workbook: Uuid) -> pivot_ops::Remembered {
    Arc::new(move |o: &SheetObject| {
        let SheetObject::Pivot { id, viz, .. } = o else {
            return None;
        };
        memory.extents.get(&ExtentKey {
            viewer,
            workbook,
            pivot: id.clone(),
            viz: viz_hash(viz),
        })
    })
}

/// The pivots of `workbook` by the sizes the caller saw last, for an answer that calculates none.
pub(crate) fn last_seen(st: &SheetsApiState, ctx: &WorkspaceContext, workbook: Uuid) -> Pivots {
    let memory = st.sheets.viz.pivots.clone();
    Pivots {
        remembered: Some(remembered(memory, ctx.principal.user_id.0, workbook)),
        ..Pivots::default()
    }
}

/// The pivots of a workbook as one viewer sees them, for one request.
#[derive(Clone, Default)]
pub struct PreparedPivots {
    viewer: Uuid,
    workbook: Uuid,
    runs: BTreeMap<String, (dto::SheetViz, Run)>,
    /// The document the runs are of.
    doc: Option<Arc<WorkbookDoc>>,
    memory: Option<Arc<PivotMemory>>,
}

/// Computes the pivots of `wb` as `ctx` on `pins`, the snapshots its formulas are read at.
///
/// Every pivot of the workbook is looked up in the viewer's cache, because an edit reports cells
/// of every sheet. The ones `want` needs, on its sheet and on every sheet a formula of the
/// workbook points at, may also wait for the engine. One that fails is an outcome, never an error.
pub(crate) async fn prepare(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    want: Want<'_>,
    pins: &BTreeMap<String, i64>,
    session_as_of: Option<DateTime<Utc>>,
) -> SheetsResult<PreparedPivots> {
    let memory = &st.sheets.viz.pivots;
    let all: Vec<(&SheetTab, &SheetObject, &dto::SheetViz)> = pivots(&wb.doc.tabs).collect();
    if all.is_empty() {
        return Ok(PreparedPivots {
            viewer: ctx.principal.user_id.0,
            workbook: wb.id,
            memory: Some(memory.clone()),
            ..PreparedPivots::default()
        });
    }
    let mut needed = want.also;
    needed.insert(want.tab.to_string());
    if want.wait != Wait::CacheOnly && all.iter().any(|(t, ..)| !needed.contains(&t.key)) {
        let refs = refs_of(st, ctx, wb).await?;
        needed.extend(refs.values().flatten().cloned());
    }
    let settings = crate::settings::load(&st.db, ctx.workspace_id).await?;
    let at = crate::refresh::point::open_at(st, wb.id, false).await?;
    let ask = Ask {
        st,
        ctx,
        wb,
        pins,
        session_as_of,
        settings: &settings,
        at: &at,
    };

    let ask = &ask;
    // The futures are made before they are streamed: a closure over borrowed items inside the
    // stream is not `Send` for every lifetime.
    let lookups: Vec<_> = all
        .iter()
        .map(|(_, o, viz)| async move {
            let run = match not_run(viz) {
                Run::Pending => ask.run(o.id(), viz, true, &OnceLock::new()).await,
                known => known,
            };
            (o.id().to_string(), ((*viz).clone(), run))
        })
        .collect();
    let mut runs: BTreeMap<String, (dto::SheetViz, Run)> = futures_util::stream::iter(lookups)
        .buffer_unordered(LOOKUPS_AT_ONCE)
        .collect()
        .await;

    let budget = match want.wait {
        Wait::CacheOnly => None,
        Wait::UpTo(d) => Some(d),
        Wait::Full => Some(st.sheets.viz.pivot_budget),
    };
    if let Some(budget) = budget {
        let todo: Vec<(&str, &dto::SheetViz)> = all
            .iter()
            .filter(|(t, o, _)| {
                needed.contains(&t.key)
                    && want
                        .only
                        .is_none_or(|ids| ids.iter().any(|id| id == o.id()))
                    && matches!(runs[o.id()].1, Run::Pending)
            })
            .map(|(_, o, viz)| (o.id(), *viz))
            .collect();
        let start = tokio::time::Instant::now();
        // Inside a dashboard tile the tile's own time limit still holds.
        let deadline = DEADLINE
            .try_with(|d| *d)
            .map_or(start + budget, |d| d.min(start + budget));
        let own_limit = st.sheets.viz.timeout.min(budget);
        let asks: Vec<_> = todo
            .into_iter()
            .map(|(id, viz)| async move {
                let started = OnceLock::new();
                let ran = DEADLINE.scope(
                    deadline,
                    tokio::time::timeout_at(deadline, ask.run(id, viz, false, &started)),
                );
                let run = ran.await.unwrap_or_else(|_| timed_out());
                let whole = want.wait == Wait::Full
                    && started
                        .get()
                        .is_some_and(|s| *s + own_limit <= deadline + FULL_BUDGET_SLACK);
                let out_of_time = matches!(&run, Run::Failed { code, .. } if *code == VIZ_TIMEOUT);
                let run = if out_of_time && !whole {
                    Run::Pending
                } else {
                    run
                };
                (id.to_string(), run)
            })
            .collect();
        let done: Vec<(String, Run)> = futures_util::stream::iter(asks)
            .buffer_unordered(PIVOTS_AT_ONCE)
            .collect()
            .await;
        for (id, run) in done {
            if let Some(x) = runs.get_mut(&id) {
                x.1 = run;
            }
        }
    }
    Ok(PreparedPivots {
        viewer: ctx.principal.user_id.0,
        workbook: wb.id,
        runs,
        doc: Some(Arc::new(wb.doc.clone())),
        memory: Some(memory.clone()),
    })
}

/// Which sheets the stored formulas of `wb` point at.
async fn refs_of(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
) -> SheetsResult<Arc<SheetRefs>> {
    let memory = &st.sheets.viz.pivots;
    if let Some(known) = memory.refs(wb.id, wb.rev) {
        return Ok(known);
    }
    let grids = crate::routes_cells::load_grids(st, ctx, wb).await?;
    let refs = tokio::task::spawn_blocking(move || {
        sheet_refs(grids.iter().map(|(k, n, g)| (k.as_str(), n.as_str(), g)))
    })
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    let refs = Arc::new(refs);
    memory.remember_refs(wb.id, wb.rev, refs.clone());
    Ok(refs)
}

const VIZ_TIMEOUT: &str = "viz_timeout";

fn timed_out() -> Run {
    Run::Failed {
        code: VIZ_TIMEOUT,
        message: crate::routes_workbook::VIZ_TIMEOUT_MESSAGE.into(),
    }
}

/// One request's way to the engine.
struct Ask<'a> {
    st: &'a SheetsApiState,
    ctx: &'a WorkspaceContext,
    wb: &'a Workbook,
    pins: &'a BTreeMap<String, i64>,
    session_as_of: Option<DateTime<Utc>>,
    settings: &'a crate::settings::SheetsSettings,
    at: &'a OpenAt,
}

impl Ask<'_> {
    async fn run(
        &self,
        pivot: &str,
        viz: &dto::SheetViz,
        cache_only: bool,
        started: &OnceLock<tokio::time::Instant>,
    ) -> Run {
        let defined = viz;
        let viz = match to_internal(viz) {
            Ok(v) => v,
            Err(e) => return failure(e),
        };
        let ran = run_with_pins(
            self.st,
            self.ctx,
            self.wb,
            &viz,
            self.pins,
            self.session_as_of,
            self.settings,
            cache_only,
            started,
        )
        .await;
        match ran {
            Ok(None) => Run::Pending,
            Err(e) => failure(e),
            Ok(Some(((result, at), src))) => {
                let result: Answer = (result, at);
                // The point's time when the pivot was read there, as a table's header says.
                let point = self
                    .at
                    .held(&src)
                    .filter(|(k, snap)| self.pins.get(k) == Some(snap))
                    .and(self.at.point.as_ref())
                    .map(|p| p.at);
                let age = self
                    .st
                    .sheets
                    .viz
                    .pivots
                    .now()
                    .saturating_duration_since(at);
                let live = || Utc::now() - chrono::Duration::from_std(age).unwrap_or_default();
                let names = names_from(&self.wb.doc, defined, &src);
                Run::Answered(Arc::new(Answered {
                    pivot: pivot.to_string(),
                    keys: CollapseKeys::new(self.st.signer.key(), self.wb.id, names),
                    viz: headed(viz, &self.wb.doc),
                    result: result.0,
                    at,
                    data_as_of: point.or(self.session_as_of).unwrap_or_else(live),
                    laid: OnceLock::new(),
                }))
            }
        }
    }
}

/// What a viewer is told of a failed run: a fixed sentence. The engine's own words may hold values
/// and stay out of the reply and of the log.
fn failure(e: ApiError<SheetsHttpError>) -> Run {
    let (code, message) = match e {
        ApiError::Domain(SheetsHttpError::SourceForbidden { object }) => (
            SOURCE_FORBIDDEN,
            format!("You do not have read access to {object}"),
        ),
        ApiError::Auth(Error::Forbidden) => (SOURCE_FORBIDDEN, FORBIDDEN.into()),
        ApiError::Domain(SheetsHttpError::Viz { code, message, .. }) => (code, message),
        ApiError::Domain(SheetsHttpError::VizUnsupportedEngine) => (
            "unsupported_engine",
            crate::routes_workbook::VIZ_ENGINE_MESSAGE.into(),
        ),
        ApiError::Domain(SheetsHttpError::VizTimeout) => return timed_out(),
        ApiError::Domain(SheetsHttpError::VizTooHeavy(noun)) => {
            ("viz_too_heavy", viz_too_heavy(noun))
        }
        ApiError::Domain(SheetsHttpError::Validation(v)) => ("invalid_input", v.message),
        ApiError::Auth(Error::NotFound(_)) => {
            let e = VizError::SourceMissing;
            (e.code(), e.message(&Labels::new("pivot", "", &[])))
        }
        _ => {
            tracing::warn!("sheets: a pivot could not be calculated");
            ("engine_error", FAILED.into())
        }
    };
    Run::Failed { code, message }
}

const SOURCE_FORBIDDEN: &str = "source_forbidden";
const FORBIDDEN: &str = "You do not have read access to the source of this pivot";

// ── Placing ─────────────────────────────────────────────────────────────────

/// One pivot as it stands on its sheet for this viewer.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedPivot {
    pub view: PivotView,
    /// Its output, or its anchor alone unless it is shown.
    pub footprint: CellRange,
    key: Option<ExtentKey>,
}

/// Every pivot of the workbook by object id.
pub type Placed = BTreeMap<String, PlacedPivot>;

/// A pivot without a result in the cells somebody wants to read.
#[derive(Debug, Clone, PartialEq)]
pub struct PivotGap {
    pub id: String,
    pub state: PivotState,
    pub code: Option<String>,
    /// Names the pivot and gives its own reason.
    pub message: String,
}

impl PivotGap {
    /// The viewer may not read what the pivot reads.
    pub(crate) fn forbidden(&self) -> bool {
        self.code.as_deref() == Some(SOURCE_FORBIDDEN)
    }
}

/// Why a cell of a pivot has no keys.
#[derive(Debug)]
pub(crate) enum NoKeys {
    /// No such pivot on the sheet.
    Gone,
    Outside,
    /// A header, or the name of a group.
    Label,
    NoResult(Box<PivotGap>),
}

/// The gap a pivot that is not `ok` leaves. `place`: what follows its name.
fn no_result(o: &SheetObject, view: &PivotView, place: &str) -> PivotGap {
    let why = match (view.state, &view.message) {
        (_, Some(m)) => m.as_str(),
        (PivotState::Empty, None) => "It has nothing to show yet.",
        (_, None) => "It is not calculated yet. Try again in a moment.",
    };
    PivotGap {
        id: o.id().to_string(),
        state: view.state,
        code: view.code.clone(),
        message: format!("The pivot \"{}\"{place} has no result. {why}", o.name()),
    }
}

fn view(state: PivotState) -> PivotView {
    PivotView {
        state,
        message: None,
        code: None,
        extent: None,
        header_rows: 0,
        label_cols: 0,
        toggles: Vec::new(),
        warnings: Vec::new(),
        masked_fields: Vec::new(),
        data_as_of: None,
    }
}

fn too_many(extent: Option<PivotExtent>) -> PivotView {
    PivotView {
        message: Some(TOO_MANY.into()),
        extent,
        ..view(PivotState::TooManyCells)
    }
}

fn meets(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

/// Why `rows` × `cols` cells do not fit at `anchor`: the sheet's edge, then tables, merged cells
/// and typed cells, then `earlier` pivots (name, range).
fn obstacle(
    grid: &Grid,
    objects: &[SheetObject],
    earlier: &[(&str, CellRange)],
    anchor: Anchor,
    (rows, cols): (u32, u32),
) -> Option<String> {
    if cols > MAX_COLS {
        return Some(format!(
            "This pivot needs {cols} columns; a sheet has {MAX_COLS}. Add a filter or move a field to Rows."
        ));
    }
    if rows > MAX_ROWS {
        return Some(format!(
            "This pivot needs {rows} rows; a sheet has {MAX_ROWS}. Add a filter or move a field to Columns."
        ));
    }
    // It fits a sheet, only not from here.
    let from = a1_range(&CellRange {
        r0: anchor.r,
        c0: anchor.c,
        r1: anchor.r,
        c1: anchor.c,
    });
    let room = MAX_COLS.saturating_sub(anchor.c);
    if cols > room {
        return Some(format!(
            "This pivot needs {cols} columns, but there is room for {room} from {from} to the right. Move it to the left."
        ));
    }
    let room = MAX_ROWS.saturating_sub(anchor.r);
    if rows > room {
        return Some(format!(
            "This pivot needs {rows} rows, but there is room for {room} from {from} down. Move it up."
        ));
    }
    let own = CellRange {
        r0: anchor.r,
        c0: anchor.c,
        r1: anchor.r + rows - 1,
        c1: anchor.c + cols - 1,
    };
    let needs = a1_range(&own);
    let over = |what: String, at: &CellRange| {
        format!(
            "This pivot needs {needs}, which overlaps {what} ({}). Move one of them.",
            a1_range(at)
        )
    };
    let table = objects
        .iter()
        .filter(|o| matches!(o, SheetObject::Table { .. }))
        .filter_map(|o| Some((o, footprint(o, (MAX_ROWS, MAX_COLS))?)))
        .find(|(_, f)| meets(f, &own));
    if let Some((o, f)) = table {
        return Some(over(format!("the table \"{}\"", o.name()), &f));
    }
    if let Some(m) = grid.merges.iter().find(|m| meets(m, &own)) {
        return Some(over("merged cells".into(), m));
    }
    let typed = grid
        .cells
        .range((own.r0, 0)..=(own.r1, u32::MAX))
        .find(|((_, c), x)| *c >= own.c0 && *c <= own.c1 && !x.input.is_empty());
    if let Some(((r, c), _)) = typed {
        let cell = CellRange {
            r0: *r,
            c0: *c,
            r1: *r,
            c1: *c,
        };
        return Some(format!(
            "This pivot needs {needs}, but {} is not empty. Clear those cells or move the pivot.",
            a1_range(&cell)
        ));
    }
    let pivot = earlier.iter().find(|(_, f)| meets(f, &own));
    pivot.map(|(name, f)| over(format!("the pivot \"{name}\""), f))
}

/// `viz` with its row fields titled by the names the columns of its source have in `doc`, which
/// the layout heads them with. A title the pivot holds itself stays.
fn headed(mut viz: SheetViz, doc: &WorkbookDoc) -> SheetViz {
    let Ok((source, _)) = effective_viz(doc, &viz) else {
        return viz;
    };
    let named = source
        .calculated
        .iter()
        .map(|c| (&c.id, &c.name))
        .chain(source.columns.iter().filter_map(|c| {
            let label = c.label.as_ref().filter(|l| !l.trim().is_empty())?;
            Some((&c.id, label))
        }))
        .collect::<HashMap<_, _>>();
    let settings = &mut viz.params.settings;
    let rows: Vec<String> = settings
        .get("pivot.rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let Some(settings) = settings.as_object_mut() else {
        return viz;
    };
    for id in rows {
        let Some(name) = named.get(&id) else {
            continue;
        };
        let all = settings
            .entry("column_settings")
            .or_insert_with(|| serde_json::json!({}));
        let Some(all) = all.as_object_mut() else {
            break;
        };
        let own = all.entry(id).or_insert_with(|| serde_json::json!({}));
        if let Some(own) = own.as_object_mut() {
            own.entry("column_title")
                .or_insert_with(|| Value::String((*name).clone()));
        }
    }
    viz
}

impl PreparedPivots {
    /// The run of pivot `id`, whose definition in `doc` is `viz`: what was prepared, unless the
    /// request has changed the pivot or its source since.
    fn run_of(&self, doc: &WorkbookDoc, id: &str, viz: &dto::SheetViz) -> Run {
        let Some((of, run)) = self.runs.get(id) else {
            return not_run(viz);
        };
        let same = self.doc.as_deref().is_some_and(|before| {
            if std::ptr::eq(before, doc) {
                return true;
            }
            // Opening and closing groups is another picture of the same answer.
            let (of, viz) = (
                pivot_ops::without_collapse(of),
                pivot_ops::without_collapse(viz),
            );
            let (was, is) = (reads(before, &of), reads(doc, &viz));
            // A calculated column may read any other table.
            let calculated = is.as_ref().is_some_and(|(t, _)| !t.calculated.is_empty());
            of == viz
                && was == is
                && (!calculated
                    || crate::doc::data_sources(before) == crate::doc::data_sources(doc))
        });
        match run {
            _ if !same => not_run(viz),
            Run::Answered(a) if of != viz => match to_internal(viz) {
                Ok(viz) => Run::Answered(Arc::new(Answered {
                    pivot: a.pivot.clone(),
                    keys: a.keys.clone(),
                    viz: headed(viz, doc),
                    result: a.result.clone(),
                    at: a.at,
                    data_as_of: a.data_as_of,
                    laid: OnceLock::new(),
                })),
                Err(_) => not_run(viz),
            },
            run => run.clone(),
        }
    }

    /// The pivots as the requester sees them, for the rules of an edit. `placed` is how they
    /// stand before it; `groups`: the edit opens or closes one by its cell.
    pub(crate) fn for_ops(&self, placed: &Placed, groups: bool) -> Pivots {
        let mut out = Pivots::default();
        let doc = self.doc.as_deref();
        let on: HashMap<&str, &str> = doc
            .into_iter()
            .flat_map(|d| pivots(&d.tabs))
            .map(|(t, o, _)| (o.id(), t.key.as_str()))
            .collect();
        for (id, p) in placed {
            let (Some((viz, run)), Some(tab)) = (self.runs.get(id), on.get(id.as_str())) else {
                continue;
            };
            let anchor = Anchor {
                r: p.footprint.r0,
                c: p.footprint.c0,
            };
            let extent = match p.view.state {
                PivotState::Ok => p.view.extent,
                // Not known anew: the size they saw last.
                PivotState::Pending => {
                    let memory = self.memory.as_ref().zip(p.key.as_ref());
                    memory.and_then(|(m, key)| m.extents.get(key))
                }
                _ => None,
            };
            let by_label = match run {
                Run::Answered(a) => a.by_label(viz),
                _ => BTreeSet::new(),
            };
            let laid = match run {
                Run::Answered(a) if groups && p.view.state == PivotState::Ok => {
                    a.layout().as_ref().ok().map(|l| (a, l))
                }
                _ => None,
            };
            let groups = laid.into_iter().flat_map(|(a, l)| {
                let key = |t: &crate::viz::layout::Toggle| a.keys.of(id, &t.path);
                l.toggles.iter().map(move |t| ((t.r, t.c), key(t)))
            });
            let seen = Seen {
                viz: viz.clone(),
                extent,
                needs: p.view.extent,
                pending: p.view.state == PivotState::Pending,
                shown: p.view.state == PivotState::Ok,
                stood: (tab.to_string(), anchor),
                groups: groups.collect(),
                by_label,
            };
            out.seen.insert(id.clone(), seen);
        }
        let (viewer, workbook) = (self.viewer, self.workbook);
        let memory = self.memory.clone();
        out.remembered = memory.map(|m| remembered(m, viewer, workbook));
        out
    }

    /// Puts the pivots of `doc` where they fit in `model` and says how each one stands. It does
    /// not evaluate: [`SheetModel::settle`] or [`SheetModel::sync`] must follow. `doc` is `None`
    /// for the document that was prepared.
    pub fn place(
        &self,
        model: &mut SheetModel,
        doc: Option<&WorkbookDoc>,
    ) -> Result<Placed, String> {
        let mut out = Placed::new();
        let Some(doc) = doc.or(self.doc.as_deref()) else {
            // No pivot in the workbook: none stays in the model.
            let all = model.tabs().iter().map(|t| (t.key.clone(), Vec::new()));
            let all: Vec<_> = all.collect();
            model.put_overlays_on(all)?;
            let keys = model.tabs().iter().map(|t| (t.key.clone(), Vec::new()));
            model.put_unknown(keys.collect())?;
            return Ok(out);
        };
        let now = self.memory.as_ref().map_or_else(Instant::now, |m| m.now());
        let mut sheets = Vec::new();
        for tab in &doc.tabs {
            let Some(grid) = model.tab(&tab.key).map(|t| &t.grid) else {
                continue;
            };
            let mut earlier: Vec<(&str, CellRange)> = Vec::new();
            let mut overlays = Vec::new();
            for (_, o, viz) in pivots(std::slice::from_ref(tab)) {
                let SheetObject::Pivot { anchor, styles, .. } = o else {
                    continue;
                };
                let anchor = *anchor;
                let run = self.run_of(doc, o.id(), viz);
                let (view, outcome, size, at) = stand(&run, now, |size| {
                    obstacle(grid, &tab.objects, &earlier, anchor, size)
                });
                let footprint = CellRange {
                    r0: anchor.r,
                    c0: anchor.c,
                    r1: anchor.r + size.0 - 1,
                    c1: anchor.c + size.1 - 1,
                };
                earlier.push((o.name(), footprint));
                if let Some(outcome) = outcome {
                    overlays.push(Overlay {
                        object: o.id().to_string(),
                        anchor,
                        outcome,
                        computed_at: at,
                        styles: styles.clone(),
                    });
                }
                let key = ExtentKey {
                    viewer: self.viewer,
                    workbook: self.workbook,
                    pivot: o.id().to_string(),
                    viz: viz_hash(viz),
                };
                out.insert(
                    o.id().to_string(),
                    PlacedPivot {
                        view,
                        footprint,
                        key: Some(key),
                    },
                );
            }
            sheets.push((tab.key.clone(), overlays));
        }
        let keys: Vec<String> = sheets.iter().map(|(k, _)| k.clone()).collect();
        model.put_overlays_on(sheets)?;
        // The model holds so many pivot cells and no more: what it left out is not shown.
        for o in keys.iter().flat_map(|k| model.overlays(k)) {
            let Some(p) = out.get_mut(&o.object) else {
                continue;
            };
            if p.view.state == PivotState::Ok && !matches!(o.outcome, OverlayOutcome::Placed(_)) {
                p.view = too_many(p.view.extent);
                p.footprint = CellRange {
                    r1: p.footprint.r0,
                    c1: p.footprint.c0,
                    ..p.footprint
                };
            }
        }
        let mut unknown = Vec::new();
        for tab in doc.tabs.iter().filter(|t| keys.contains(&t.key)) {
            let merges = model.tab(&tab.key).map_or(&[][..], |t| &t.grid.merges);
            let list = pivots(std::slice::from_ref(tab)).filter_map(|(_, o, viz)| {
                let placed = out.get(o.id())?;
                self.unknown_cells(placed, viz, &tab.objects, merges)
            });
            unknown.push((tab.key.clone(), list.collect()));
        }
        model.put_unknown(unknown)?;
        Ok(out)
    }

    /// The cells a formula cannot know because this pivot has no output to show in them; `None`
    /// when it has one, or none to come.
    ///
    /// * The viewer's own size is known (the result has it, or they saw one within the hour):
    ///   those cells.
    /// * Not calculated yet: everything right of and below the anchor, until the first result.
    /// * It failed: that would keep a whole-column `SUM` at `#N/A` for good, so only where its
    ///   output could be: the columns its definition gives (all, when it has a column field), and
    ///   no further than the first cell, table or merge that would block it.
    fn unknown_cells(
        &self,
        placed: &PlacedPivot,
        viz: &dto::SheetViz,
        objects: &[SheetObject],
        merges: &[CellRange],
    ) -> Option<Unknown> {
        let v = &placed.view;
        if matches!(v.state, PivotState::Ok | PivotState::Empty) {
            return None;
        }
        let (r0, c0) = (placed.footprint.r0, placed.footprint.c0);
        let sized = |e: PivotExtent| CellRange {
            r0,
            c0,
            r1: r0.saturating_add(e.rows.max(1) - 1).min(MAX_ROWS - 1),
            c1: c0.saturating_add(e.cols.max(1) - 1).min(MAX_COLS - 1),
        };
        let seen = || {
            // Not for a viewer who may no longer read the source.
            let allowed = v.code.as_deref() != Some(SOURCE_FORBIDDEN);
            let key = placed.key.as_ref().filter(|_| allowed)?;
            self.memory.as_ref()?.extents.get(key)
        };
        let all = |range| Unknown {
            range,
            reach: Reach::All,
        };
        if let Some(extent) = v.extent.or_else(seen) {
            return Some(all(sized(extent)));
        }
        let edge = |cols: u32| {
            sized(PivotExtent {
                rows: MAX_ROWS,
                cols,
            })
        };
        if v.state == PivotState::Pending {
            return Some(all(edge(MAX_COLS)));
        }
        let cols = to_internal(viz)
            .ok()
            .and_then(|v| columns_by_definition(&v));
        let tables = objects
            .iter()
            .filter(|o| matches!(o, SheetObject::Table { .. }))
            .filter_map(|o| footprint(o, (MAX_ROWS, MAX_COLS)));
        Some(Unknown {
            range: edge(cols.unwrap_or(MAX_COLS)),
            reach: Reach::UntilFilled(tables.chain(merges.iter().copied()).collect()),
        })
    }

    /// The pivot of sheet `tab` that leaves cells of `range` without a value, as a formula over
    /// them would find it: one that stands in the range before one that may reach it, and one
    /// with nothing to show last.
    pub(crate) fn gap(
        &self,
        model: &SheetModel,
        placed: &Placed,
        tab: &str,
        range: &CellRange,
    ) -> Option<PivotGap> {
        let doc = self.doc.as_deref()?;
        let sheet = doc.tabs.iter().find(|t| t.key == tab)?;
        let merges = model.tab(tab).map_or(&[][..], |t| &t.grid.merges);
        let (mut reaching, mut empty) = (None, None);
        for (_, o, viz) in pivots(std::slice::from_ref(sheet)) {
            let Some(p) = placed.get(o.id()) else {
                continue;
            };
            if p.view.state == PivotState::Ok {
                continue;
            }
            let gap = || no_result(o, &p.view, " in this range");
            let inside = meets(&p.footprint, range);
            if p.view.state == PivotState::Empty {
                if inside {
                    empty.get_or_insert_with(gap);
                }
            } else if self
                .unknown_cells(p, viz, &sheet.objects, merges)
                .is_some_and(|u| model.reads_unknown(tab, &u, range))
            {
                if inside {
                    return Some(gap());
                }
                reaching.get_or_insert_with(gap);
            }
        }
        reaching.or(empty)
    }

    /// The keys behind the value cell `at` of pivot `id` on sheet `tab`, from its anchor.
    pub(crate) fn cell_keys(
        &self,
        model: &SheetModel,
        placed: &Placed,
        tab: &str,
        id: &str,
        at: Anchor,
    ) -> Result<DrillCell, NoKeys> {
        let doc = self.doc.as_deref().ok_or(NoKeys::Gone)?;
        let sheet = doc.tabs.iter().find(|t| t.key == tab);
        let pivot = sheet.and_then(|t| t.objects.iter().find(|o| o.id() == id));
        let (Some(pivot), Some(stands)) = (pivot, placed.get(id)) else {
            return Err(NoKeys::Gone);
        };
        let shown = model.overlays(tab).iter().find(|o| o.object == id);
        match shown.map(|o| &o.outcome) {
            Some(OverlayOutcome::Placed(l)) if stands.view.state == PivotState::Ok => {
                if at.r >= l.rows || at.c >= l.cols {
                    return Err(NoKeys::Outside);
                }
                l.paths(at.r, at.c).ok_or(NoKeys::Label)
            }
            _ => Err(NoKeys::NoResult(Box::new(no_result(
                pivot,
                &stands.view,
                "",
            )))),
        }
    }

    /// A notice for every pivot without a result that leaves something out of a file of `range` of
    /// sheet `tab`: it stands there or may fill a cell there, or a formula there reads it, on any
    /// sheet. The file's job is stored, so none of them says how large a pivot is.
    pub(crate) fn left_out(
        &self,
        model: &mut SheetModel,
        placed: &Placed,
        tab: &str,
        range: &CellRange,
    ) -> Vec<dto::ExportWarning> {
        let mut out = Vec::new();
        for (on, o, viz) in self.doc.iter().flat_map(|d| pivots(&d.tabs)) {
            let Some(p) = placed.get(o.id()) else {
                continue;
            };
            let merges = model.tab(&on.key).map_or(&[][..], |t| &t.grid.merges);
            let Some(area) = self.unknown_cells(p, viz, &on.objects, merges) else {
                continue;
            };
            let here = on.key == tab
                && (meets(&p.footprint, range) || model.reads_unknown(tab, &area, range));
            if !here && !model.rests_on(tab, range, &on.key, &area) {
                continue;
            }
            let why = match (p.view.state, &p.view.message) {
                (PivotState::Blocked, _) => {
                    "It does not fit where it is. Open its sheet to see what is in the way."
                }
                (PivotState::Pending, _) | (_, None) => {
                    "It was not calculated in time. Try the export again."
                }
                (_, Some(m)) => m.as_str(),
            };
            out.push(dto::ExportWarning {
                code: dto::ExportWarningCode::PivotWithoutResult,
                message: format!(
                    "The pivot \"{}\" has no result in this file. {why}",
                    o.name()
                ),
                count: None,
            });
        }
        out
    }

    /// Whether a pivot that sheet `tab` shows, or its formulas read on another sheet, is not
    /// calculated yet: `pivots/run` with no ids calculates it. `doc` as for [`Self::place`].
    pub(crate) fn waits(
        &self,
        model: &SheetModel,
        placed: &Placed,
        doc: Option<&WorkbookDoc>,
        tab: &str,
    ) -> bool {
        let pending = |o: &SheetObject| {
            let p = placed.get(o.id());
            p.is_some_and(|p| p.view.state == PivotState::Pending)
        };
        let on: BTreeSet<&str> = doc
            .or(self.doc.as_deref())
            .into_iter()
            .flat_map(|d| &d.tabs)
            .filter(|t| t.objects.iter().any(pending))
            .map(|t| t.key.as_str())
            .collect();
        !on.is_empty()
            && reaches(&model.sheets_read(), tab)
                .iter()
                .any(|t| on.contains(t.as_str()))
    }

    /// Keeps the sizes `placed` shows for this viewer's later edits.
    pub fn remember(&self, placed: &Placed) {
        let Some(memory) = &self.memory else { return };
        for p in placed.values() {
            let Some(key) = &p.key else { continue };
            match (p.view.state, p.view.extent) {
                (PivotState::Ok, Some(extent)) => memory.extents.put(key.clone(), extent),
                // Not known anew: the last size still holds.
                (PivotState::Pending, _) => {}
                // A failure that may pass; a viewer who lost the source loses the size too.
                (PivotState::Error, _) if p.view.code.as_deref() != Some(SOURCE_FORBIDDEN) => {}
                _ => memory.extents.forget(key),
            }
        }
    }

    /// The data tabs the pivots on `sheets` read, lookup tables of calculated columns included.
    pub(crate) fn tables(&self, sheets: &BTreeSet<String>) -> BTreeSet<String> {
        let Some(doc) = self.doc.as_deref() else {
            return BTreeSet::new();
        };
        let mut out = BTreeSet::new();
        for (tab, _, viz) in pivots(&doc.tabs) {
            if !sheets.contains(&tab.key) {
                continue;
            }
            let Some((source, _)) = reads(doc, viz) else {
                continue;
            };
            for c in &source.calculated {
                out.extend(crate::sheet::lift::tables_named(&c.formula));
            }
            out.insert(source.name);
        }
        out
    }
}

/// How a run stands on its sheet: what the header says, what the model shows (`None`: nothing),
/// the rows and columns it takes, and when its data was read.
fn stand(
    run: &Run,
    now: Instant,
    obstacle: impl Fn((u32, u32)) -> Option<String>,
) -> (PivotView, Option<OverlayOutcome>, (u32, u32), Instant) {
    const ONE: (u32, u32) = (1, 1);
    let not_available = Some(OverlayOutcome::Error(NOT_AVAILABLE));
    let a = match run {
        Run::Empty => return (view(PivotState::Empty), None, ONE, now),
        Run::Pending => return (view(PivotState::Pending), not_available, ONE, now),
        Run::Failed { code, message } => {
            let v = PivotView {
                code: Some((*code).into()),
                message: Some(message.clone()),
                ..view(PivotState::Error)
            };
            return (v, not_available, ONE, now);
        }
        Run::Answered(a) => a,
    };
    let about = |v: PivotView| PivotView {
        warnings: a
            .result
            .warnings
            .iter()
            // A cut result is not shown at all, and the state says so.
            .filter(|w| w.code != VizWarningCode::TooManyRows)
            .map(|w| w.message.clone())
            .collect(),
        masked_fields: a.result.masked_fields.clone(),
        data_as_of: Some(a.data_as_of),
        ..v
    };
    let l = match a.layout() {
        Ok(l) => l,
        Err(LayoutError::TooManyCells { rows, cols }) => {
            let n = |x: &u64| u32::try_from(*x).unwrap_or(u32::MAX);
            let extent = PivotExtent {
                rows: n(rows),
                cols: n(cols),
            };
            return (about(too_many(Some(extent))), not_available, ONE, a.at);
        }
        Err(LayoutError::Truncated) => return (about(too_many(None)), not_available, ONE, a.at),
        Err(LayoutError::MissingGroups(m)) => {
            let v = PivotView {
                code: Some("invalid_input".into()),
                message: Some(m.clone()),
                ..view(PivotState::Error)
            };
            return (v, not_available, ONE, a.at);
        }
    };
    if l.rows == 0 || l.cols == 0 {
        return (view(PivotState::Empty), None, ONE, a.at);
    }
    let size = (l.rows, l.cols);
    let extent = Some(PivotExtent {
        rows: l.rows,
        cols: l.cols,
    });
    if let Some(message) = obstacle(size) {
        let v = PivotView {
            message: Some(message),
            extent,
            ..view(PivotState::Blocked)
        };
        return (about(v), Some(OverlayOutcome::Error(SPILL)), ONE, a.at);
    }
    let v = PivotView {
        extent,
        header_rows: l.header_rows,
        label_cols: l.label_cols,
        toggles: l
            .toggles
            .iter()
            .map(|t| PivotToggleCell {
                r: t.r,
                c: t.c,
                collapsed: t.collapsed,
            })
            .collect(),
        ..view(PivotState::Ok)
    };
    (
        about(v),
        Some(OverlayOutcome::Placed(l.clone())),
        size,
        a.at,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(viewer: u128, pivot: &str) -> ExtentKey {
        ExtentKey {
            viewer: Uuid::from_u128(viewer),
            workbook: Uuid::from_u128(9),
            pivot: pivot.into(),
            viz: "v".into(),
        }
    }

    const FOUR: PivotExtent = PivotExtent { rows: 4, cols: 2 };

    #[test]
    fn a_size_is_one_viewers_and_lasts_an_hour() {
        let start = Instant::now();
        let now = Arc::new(Mutex::new(start));
        let clock = now.clone();
        let m = ExtentMemo::new(10, Arc::new(move || *clock.lock().unwrap()));
        m.put(key(1, "p1"), FOUR);
        assert_eq!(m.get(&key(1, "p1")), Some(FOUR));
        assert_eq!(m.get(&key(2, "p1")), None, "another viewer");
        assert_eq!(m.get(&key(1, "p2")), None, "another pivot");
        let edited = ExtentKey {
            viz: "w".into(),
            ..key(1, "p1")
        };
        assert_eq!(m.get(&edited), None, "another definition");
        *now.lock().unwrap() = start + Duration::from_secs(3599);
        assert_eq!(m.get(&key(1, "p1")), Some(FOUR));
        *now.lock().unwrap() = start + Duration::from_secs(3600);
        assert_eq!(m.get(&key(1, "p1")), None);
    }

    #[test]
    fn the_memo_stays_within_its_cap_and_keeps_the_newest() {
        let start = Instant::now();
        let n = Arc::new(Mutex::new(start));
        let clock = n.clone();
        let m = ExtentMemo::new(100, Arc::new(move || *clock.lock().unwrap()));
        for i in 0..1_000 {
            *n.lock().unwrap() = start + Duration::from_millis(i);
            m.put(key(1, &format!("p{i}")), FOUR);
            assert!(m.len() <= 100, "{} after {i}", m.len());
        }
        assert!(m.get(&key(1, "p999")).is_some());
        assert!(m.get(&key(1, "p950")).is_some());
        assert!(m.get(&key(1, "p1")).is_none());
    }

    #[test]
    fn a_definition_hashes_the_same_in_any_key_order() {
        let of = |params: &str, op: &str| {
            let json = format!(
                r#"{{"source":{{"tab":"t1"}},"viz_type":"pivot_table","params":{params},
                    "filters":[{{"column":"a","op":"{op}","values":["x"]}}]}}"#
            );
            viz_hash(&serde_json::from_str(&json).unwrap())
        };
        let (a, b) = (
            r#"{"version":2,"spec":{"m":[{"x":1,"y":2}],"d":[]}}"#,
            r#"{"spec":{"d":[],"m":[{"y":2,"x":1}]},"version":2}"#,
        );
        assert_eq!(of(a, "eq"), of(b, "eq"));
        assert_ne!(of(a, "eq"), of(a, "ne"));
        assert_ne!(of(a, "eq"), of(&a.replace("\"d\":[]", "\"d\":[1]"), "eq"));
    }

    fn grid(inputs: &[&str]) -> Grid {
        let mut g = Grid::default();
        for (r, i) in inputs.iter().enumerate() {
            let cell = crate::sheet::content::GridCell {
                input: i.to_string(),
                style: Default::default(),
            };
            g.cells.insert((r as u32, 0), cell);
        }
        g
    }

    #[test]
    fn sheets_are_found_by_the_names_formulas_use() {
        let sheets = [
            ("a", "A", grid(&["='my b'!A1+1", "text ! B", "=C2"])),
            ("b", "My B", grid(&["=SUM(C!A:A)", "=Gone!A1"])),
            ("c", "C", grid(&["1"])),
            // IronCalc's lexer panics on the second one.
            ("d", "D", grid(&["=\"C!A1\"", "=C!INDIRECT(\"A1\")"])),
        ];
        let refs = sheet_refs(sheets.iter().map(|(k, n, g)| (*k, *n, g)));
        let of = |k: &str| refs[k].iter().cloned().collect::<Vec<_>>();
        assert_eq!(of("a"), ["b"]);
        assert_eq!(of("b"), ["c"]);
        assert!(of("c").is_empty() && of("d").is_empty());
        let far: Vec<_> = reaches(&refs, "a").into_iter().collect();
        assert_eq!(far, ["a", "b", "c"]);
        assert_eq!(reaches(&refs, "d").len(), 1);
    }
}
