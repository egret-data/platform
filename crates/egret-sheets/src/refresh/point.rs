//! The refresh point: one Iceberg snapshot per source, shared by every reader of a `scheduled` or
//! `manual` workbook (spec §4.3 the run, §4.4 reading at a point).
//!
//! A point holds snapshot ids, never rows: every reader still runs the source SQL as themselves,
//! so their own row filters and masks apply at that snapshot.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_query_api::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::policy::load_policy;
use crate::dto::{
    RefreshMode, RefreshState, RefreshStatus, RefreshTabStatus, RefreshVia, SheetTab, TabWarning,
    TabWarningCode, Workbook,
};
use crate::routes_workbook::{
    calc_lookups, calc_plan, current_snapshot, data_source, describe, lookup_snapshots, LookupPins,
    SheetsApiState, SheetsHttpError, SheetsResult,
};
use crate::source::{self, ResolvedSource, SourceError};
use crate::tab::{self, ViewerExec};
use crate::{audit, count, store};

/// A data tab's validation count may take this long before the run records `engine_timeout`.
pub const TAB_TIMEOUT: Duration = Duration::from_secs(60);

/// What a refresh run stores: the snapshot of every table the workbook's data tabs read, taken
/// as one run.
///
/// `pins` is keyed by the **table key** of a source (`catalog.schema.table`, the key the session
/// pins use), never by a tab's name or position, so renaming or reordering tabs keeps the point
/// valid. The grid-first redesign will name a source by its own id; this key is that source
/// identity today and the one place to change then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshPoint {
    pub pins: BTreeMap<String, i64>,
    pub at: DateTime<Utc>,
    pub by: Uuid,
    pub via: RefreshVia,
}

/// The `point` column: the time lives in `point_at`.
#[derive(Serialize, Deserialize)]
struct StoredPoint {
    pins: BTreeMap<String, i64>,
    by: Uuid,
    via: RefreshVia,
}

impl RefreshPoint {
    pub(crate) fn from_stored(v: Value, at: DateTime<Utc>) -> Result<Self, Error> {
        let s: StoredPoint = serde_json::from_value(v)
            .map_err(|e| Error::Internal(anyhow::anyhow!("stored refresh point: {e}")))?;
        Ok(Self {
            pins: s.pins,
            at,
            by: s.by,
            via: s.via,
        })
    }

    fn to_stored(&self) -> Value {
        serde_json::to_value(StoredPoint {
            pins: self.pins.clone(),
            by: self.by,
            via: self.via,
        })
        .expect("a refresh point serialises")
    }
}

// ── Reading at a point (spec §4.4) ──────────────────────────────────────────

/// What `open_data` reads the policy for: the mode, and the point when this read uses it.
pub(crate) struct OpenAt {
    pub mode: RefreshMode,
    pub point: Option<RefreshPoint>,
}

impl OpenAt {
    /// The point's snapshot of `src`, when it holds one.
    pub fn held(&self, src: &ResolvedSource) -> Option<(String, i64)> {
        let key = src.pin_key()?;
        let snap = *self.point.as_ref()?.pins.get(&key)?;
        Some((key, snap))
    }
}

/// The mode and point an open reads at. A personal Refresh (`personal`) reads the latest data
/// and never the point (O7), but still reports the mode.
pub(crate) async fn open_at(
    st: &SheetsApiState,
    workbook: Uuid,
    personal: bool,
) -> SheetsResult<OpenAt> {
    let policy = load_policy(&st.db.pool, workbook).await?;
    let mode = policy.as_ref().map_or(RefreshMode::OnOpen, |p| p.mode);
    let point = match policy {
        Some(p) if !personal && mode != RefreshMode::OnOpen => p.point,
        _ => None,
    };
    Ok(OpenAt { mode, point })
}

/// The snapshot a data tab's own source is read at.
#[derive(Clone)]
pub(crate) struct Primary {
    pub pins: BTreeMap<String, i64>,
    /// The point's snapshot was used for the source.
    pub at_point: bool,
    pub warnings: Vec<TabWarning>,
    /// The source's columns at `pins`, when choosing the snapshot had to read them.
    pub columns: Option<Vec<egret_core::ColumnMeta>>,
}

impl Primary {
    /// The `point_expired` warning, when the engine no longer keeps the point's snapshot and
    /// `pins` hold the latest one instead.
    pub fn expired(&self) -> Option<&TabWarning> {
        self.warnings
            .iter()
            .find(|w| w.code == TabWarningCode::PointExpired)
    }

    /// The time of the data read: the point's, or `None` when the latest is read.
    pub fn point_at(&self, at: &OpenAt) -> Option<DateTime<Utc>> {
        at.point.as_ref().filter(|_| self.at_point).map(|p| p.at)
    }
}

fn warning(code: TabWarningCode, message: &str) -> TabWarning {
    TabWarning {
        code,
        message: message.into(),
    }
}

const PARTIAL: &str = "Part of this data is newer than the last refresh.";
const LIVE: &str = "Live data: this source cannot be held at a point in time.";

/// `latest` is the source's current snapshot (`None` = it cannot be pinned). With a point, the
/// point's snapshot for the source's table key wins; a table the point does not know reads the
/// latest (`point_partial`).
pub(crate) fn choose_primary(at: &OpenAt, latest: Option<(String, i64)>) -> Primary {
    let mut out = Primary {
        pins: BTreeMap::new(),
        at_point: false,
        warnings: Vec::new(),
        columns: None,
    };
    let Some((key, latest)) = latest else {
        if at.mode != RefreshMode::OnOpen {
            out.warnings.push(warning(TabWarningCode::LiveSource, LIVE));
        }
        return out;
    };
    match at.point.as_ref().and_then(|p| p.pins.get(&key)) {
        Some(snap) => {
            out.pins.insert(key, *snap);
            out.at_point = true;
        }
        None => {
            if at.point.is_some() {
                out.warnings
                    .push(warning(TabWarningCode::PointPartial, PARTIAL));
            }
            out.pins.insert(key, latest);
        }
    }
    out
}

/// The snapshot `ctx` reads `src` at: the single resolution behind a table's open, its header,
/// every sheet formula over it and every chart or pivot on it, so they all read the same data.
///
/// The point's snapshot is tried as `ctx`. When the engine no longer keeps it, the latest is
/// read instead, with the `point_expired` warning. The point needs no current snapshot: a failed
/// read of that one is an error only where the latest data is what would be read.
pub(crate) async fn resolve_primary(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    at: &OpenAt,
) -> SheetsResult<Primary> {
    let (mut chosen, latest) = match current_snapshot(st, ctx, src).await {
        Ok(latest) => (choose_primary(at, latest.clone()), Ok(latest)),
        Err(e) => {
            let known = at.held(src);
            if known.is_none() || forbidden(&e) {
                return Err(e);
            }
            (choose_primary(at, known), Err(e))
        }
    };
    if !chosen.at_point {
        return Ok(chosen);
    }
    if let Ok(columns) = describe(st, ctx, src, &chosen.pins).await {
        chosen.columns = Some(columns);
        return Ok(chosen);
    }
    let pins: BTreeMap<_, _> = latest?.into_iter().collect();
    let columns = describe(st, ctx, src, &pins).await?;
    // The describe above worked as the viewer, so the name is one they may read.
    let warnings = at
        .point
        .iter()
        .map(|p| expired_warning(p.at, &src.object))
        .collect();
    Ok(Primary {
        pins,
        at_point: false,
        warnings,
        columns: Some(columns),
    })
}

fn forbidden(e: &ApiError<SheetsHttpError>) -> bool {
    matches!(
        e,
        ApiError::Domain(SheetsHttpError::SourceForbidden { .. })
            | ApiError::Auth(Error::Forbidden)
    )
}

/// Why a source could not be resolved; what a table's header may say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadFail {
    Forbidden,
    Failed,
}

/// The sources of one request, each resolved once: whatever reads a source during the request
/// reads the same snapshot, even when its data changes in between.
pub(crate) struct Reads {
    pub at: OpenAt,
    #[allow(clippy::type_complexity)]
    seen: std::sync::Mutex<
        BTreeMap<(Uuid, String), Arc<tokio::sync::OnceCell<Result<Primary, ReadFail>>>>,
    >,
}

impl Reads {
    pub fn new(at: OpenAt) -> Self {
        Self {
            at,
            seen: Default::default(),
        }
    }

    /// [`resolve_primary`] of `src`, run once per source and answered from memory after that.
    pub async fn primary(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        src: &ResolvedSource,
    ) -> Result<Primary, ReadFail> {
        let key = (src.database_id, src.from_clause(&BTreeMap::new()));
        let cell = {
            let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
            seen.entry(key).or_default().clone()
        };
        cell.get_or_init(|| async {
            resolve_primary(st, ctx, src, &self.at).await.map_err(|e| {
                if forbidden(&e) {
                    ReadFail::Forbidden
                } else {
                    ReadFail::Failed
                }
            })
        })
        .await
        .clone()
    }
}

/// What a data tab is read at.
pub(crate) struct TabRead {
    /// The tab's own source.
    pub primary: Primary,
    pub columns: Vec<egret_core::ColumnMeta>,
    /// The source's snapshot and those of the lookup tables its calculated columns read; empty
    /// when the source cannot be pinned.
    pub pins: BTreeMap<String, i64>,
    pub warnings: Vec<TabWarning>,
}

/// Data tab `tab` of `doc` as an open reads it at `at`: what its session pins, and what a chart
/// or pivot on it reads without one.
pub(crate) async fn read_tab(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    doc: &crate::dto::WorkbookDoc,
    tab: &SheetTab,
    src: &ResolvedSource,
    at: &OpenAt,
) -> SheetsResult<TabRead> {
    let mut primary = resolve_primary(st, ctx, src, at).await?;
    let columns = match primary.columns.take() {
        Some(c) => c,
        None => describe(st, ctx, src, &primary.pins).await?,
    };
    let mut pins = primary.pins.clone();
    let mut warnings = primary.warnings.clone();
    if !pins.is_empty() {
        let partial = |w: &TabWarning| w.code == TabWarningCode::PointPartial;
        let (lookups, warn) = choose_lookups(
            at,
            primary.at_point,
            lookup_snapshots(st, ctx, doc, tab).await,
            warnings.iter().any(partial),
        );
        warnings.extend(warn);
        for (key, snap) in lookups {
            pins.entry(key).or_insert(snap);
        }
    }
    Ok(TabRead {
        primary,
        columns,
        pins,
        warnings,
    })
}

/// [`read_tab`] of a read that carries no session, and the time of the data it reads. `None`
/// when the workbook has no point for the tab's source: the read is then live, as before.
pub(crate) async fn read_without_session(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    workbook: Uuid,
    doc: &crate::dto::WorkbookDoc,
    tab: &SheetTab,
    src: &ResolvedSource,
) -> SheetsResult<Option<(TabRead, Option<DateTime<Utc>>)>> {
    let at = open_at(st, workbook, false).await?;
    if at.held(src).is_none() {
        return Ok(None);
    }
    let read = read_tab(st, ctx, doc, tab, src, &at).await?;
    let point_at = read.primary.point_at(&at);
    Ok(Some((read, point_at)))
}

/// The lookup tables' snapshots: the point's where it has them (the source was read at the
/// point), else the latest; `Some(warning)` when a lookup the point does not know had to be
/// read at the latest.
pub(crate) fn choose_lookups(
    at: &OpenAt,
    at_point: bool,
    latest: BTreeMap<String, i64>,
    already_partial: bool,
) -> (BTreeMap<String, i64>, Option<TabWarning>) {
    let (Some(point), true) = (&at.point, at_point) else {
        return (latest, None);
    };
    let mut partial = false;
    let pins = latest
        .into_iter()
        .map(|(key, snap)| match point.pins.get(&key) {
            Some(p) => (key, *p),
            None => {
                partial = true;
                (key, snap)
            }
        })
        .collect();
    let warn =
        (partial && !already_partial).then(|| warning(TabWarningCode::PointPartial, PARTIAL));
    (pins, warn)
}

/// "Data of c.s.orders from 08:00, 22 Dec is no longer kept. Showing the latest data." (UTC; the response also
/// carries no `point_at`, so a client never shows a time it did not read).
pub(crate) fn expired_warning(point_at: DateTime<Utc>, object: &str) -> TabWarning {
    TabWarning {
        code: TabWarningCode::PointExpired,
        message: format!(
            "Data of {object} from {} is no longer kept. Showing the latest data.",
            point_at.format("%H:%M, %-d %b")
        ),
    }
}

// ── The run (spec §4.3) ─────────────────────────────────────────────────────

struct TabFailure {
    key: String,
    code: &'static str,
    message: String,
}

impl TabFailure {
    fn new(tab: &SheetTab, code: &'static str, message: String) -> Self {
        Self {
            key: tab.key.clone(),
            code,
            message,
        }
    }
    fn engine_error(tab: &SheetTab, object: &str) -> Self {
        Self::new(
            tab,
            "engine_error",
            format!("The query engine could not read {object}. Try again later."),
        )
    }
    /// An engine answer to a statement on `object`, by what the viewer may be told.
    fn from_engine(tab: &SheetTab, object: &str, e: &Error) -> Self {
        match e {
            Error::Forbidden => Self::new(
                tab,
                "source_forbidden",
                format!("You do not have read access to {object}"),
            ),
            Error::NotFound(_) => {
                Self::new(tab, "source_missing", format!("{object} no longer exists"))
            }
            _ => Self::engine_error(tab, object),
        }
    }
    fn timeout(tab: &SheetTab) -> Self {
        Self::new(
            tab,
            "engine_timeout",
            "Counting rows took more than 60 seconds".into(),
        )
    }
}

fn internal<E: Into<anyhow::Error>>(e: E) -> Error {
    Error::Internal(e.into())
}

/// Validates one data tab as `ctx` and returns the snapshots it reads (its own table and the
/// lookup tables its calculated columns use): the source resolves, the engine describes it at
/// the snapshot, the tab's calculated columns, filters and sort compile, and the filtered rows
/// count.
async fn validate_tab(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
) -> Result<BTreeMap<String, i64>, TabFailure> {
    let spec = data_source(tab).map_err(|_| TabFailure::engine_error(tab, &tab.name))?;
    let src: ResolvedSource = source::resolve(&st.db, &*st.pdp, ctx, spec)
        .await
        .map_err(|e| match e {
            SourceError::Forbidden { object } => {
                TabFailure::from_engine(tab, &object, &Error::Forbidden)
            }
            SourceError::NotFound(_) => {
                TabFailure::from_engine(tab, &tab.name, &Error::NotFound(String::new()))
            }
            _ => TabFailure::engine_error(tab, &tab.name),
        })?;
    let mut pins = BTreeMap::new();
    if let Some((key, snap)) = current_snapshot(st, ctx, &src)
        .await
        .map_err(|_| TabFailure::engine_error(tab, &src.object))?
    {
        pins.insert(key, snap);
        for (key, snap) in lookup_snapshots(st, ctx, &wb.doc, tab).await {
            pins.entry(key).or_insert(snap);
        }
    }
    let columns = st
        .exec
        .describe_as(
            ctx.workspace_id.0,
            src.database_id,
            ctx.principal.user_id,
            &src.describe_sql(&pins),
        )
        .await
        .map_err(|e| TabFailure::from_engine(tab, &src.object, &e))?;
    let lookups = calc_lookups(st, ctx, &wb.doc, tab, false, LookupPins::Session(&pins)).await;
    let calc = calc_plan(
        tab,
        &src,
        &pins,
        &columns,
        &lookups,
        Utc::now(),
        crate::doc::MAX_CALC_COLUMNS,
    );
    // Count, seek and the tab planner build Trino SQL; another engine is validated by describe.
    if src.engine != Engine::Trino {
        return Ok(pins);
    }
    let plan = tab::plan_tab(tab, &calc, &columns, &[])
        .map_err(|_| TabFailure::engine_error(tab, &src.object))?;
    let exec = ViewerExec {
        exec: st.exec.clone(),
        ws: ctx.workspace_id.0,
        database_id: src.database_id,
        viewer: ctx.principal.user_id,
    };
    match tokio::time::timeout(TAB_TIMEOUT, count::count(&plan.resolved, &exec)).await {
        Err(_) => Err(TabFailure::timeout(tab)),
        Ok(Ok(_)) => Ok(pins),
        Ok(Err(crate::resolved::TabQueryError::Engine(e))) => {
            Err(TabFailure::from_engine(tab, &src.object, &e))
        }
        Ok(Err(_)) => Err(TabFailure::engine_error(tab, &src.object)),
    }
}

const LOCK_TRY: &str = "SELECT pg_try_advisory_xact_lock(hashtext('sheets.refresh:' || $1::text))";
const LOCK_WAIT: &str = "SELECT pg_advisory_xact_lock(hashtext('sheets.refresh:' || $1::text))";

/// Workbooks this process is refreshing right now.
static RUNNING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<Uuid>>> =
    std::sync::OnceLock::new();

struct Claim(Uuid);

impl Claim {
    fn take(workbook: Uuid) -> Option<Claim> {
        let set = RUNNING.get_or_init(Default::default);
        let mut set = set.lock().unwrap_or_else(|e| e.into_inner());
        set.insert(workbook).then(|| Claim(workbook))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(set) = RUNNING.get() {
            set.lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }
}

/// Refreshes `workbook` as `ctx` (spec §4.3). Every data tab is validated; when all pass, the
/// point moves to the snapshots they read, else the old point stays and the status says which
/// tabs failed and why. Returns `skipped` (nothing stored, nothing audited) when the workbook
/// is trashed or another run of it holds the lock.
pub async fn run_point(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    workbook: Uuid,
    via: RefreshVia,
) -> SheetsResult<RefreshStatus> {
    let skipped = |at| RefreshStatus {
        state: RefreshState::Skipped,
        at,
        via,
        tabs: Vec::new(),
    };
    let wb = store::get(&st.db, ctx.workspace_id, workbook)
        .await?
        .ok_or_else(|| Error::NotFound("sheet".into()))?;
    if wb.deleted_at.is_some() {
        return Ok(skipped(Utc::now()));
    }
    // One run per workbook at a time, and none of them holds a pool connection while the
    // engine validates (up to a minute per tab): this process's runs are told apart by an
    // in-memory claim, a run in another process (or a test holding the lock) by a short
    // `try` on the advisory lock taken and released here.
    let Some(_claim) = Claim::take(workbook) else {
        return Ok(skipped(Utc::now()));
    };
    let mut probe = st.db.pool.begin().await.map_err(internal)?;
    let locked: bool = sqlx::query_scalar(LOCK_TRY)
        .bind(workbook)
        .fetch_one(&mut *probe)
        .await
        .map_err(internal)?;
    probe.rollback().await.map_err(internal)?;
    if !locked {
        return Ok(skipped(Utc::now()));
    }

    let mut pins = BTreeMap::new();
    let mut failures = Vec::new();
    let mut tabs = 0usize;
    // Schema-1 data tabs and the table objects of schema-2 sheets (key = object id).
    for tab in crate::doc::data_sources(&wb.doc) {
        tabs += 1;
        match validate_tab(st, ctx, &wb, &tab).await {
            Ok(p) => pins.extend(p),
            Err(f) => failures.push(f),
        }
    }

    let at = Utc::now();
    let ok = failures.is_empty();
    let status = RefreshStatus {
        state: if ok {
            RefreshState::Ok
        } else {
            RefreshState::Failed
        },
        at,
        via,
        tabs: failures
            .iter()
            .map(|f| RefreshTabStatus {
                key: f.key.clone(),
                code: f.code.into(),
                message: f.message.clone(),
            })
            .collect(),
    };
    let point = ok.then(|| {
        RefreshPoint {
            pins,
            at,
            by: ctx.principal.user_id.0,
            via,
        }
        .to_stored()
    });
    let status_json = serde_json::to_value(&status).map_err(internal)?;
    // A short transaction: wait for the lock (a run elsewhere is recording), then store.
    let mut tx = st.db.pool.begin().await.map_err(internal)?;
    sqlx::query(LOCK_WAIT)
        .bind(workbook)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    let stored = store::policy_record_run(
        &mut tx,
        workbook,
        point.as_ref().map(|p| (p, at)),
        &status_json,
    )
    .await?;
    if stored && point.is_some() {
        // Data tabs that follow the point re-open (S5 §6.2).
        crate::collab::hub::notify(&mut tx, workbook, crate::collab::hub::LiveKind::Refresh)
            .await?;
    }
    tx.commit().await.map_err(internal)?;
    if !stored {
        // The workbook went back to `on_open` while this ran: nothing was stored, so nothing
        // is claimed (no audit event saying it worked).
        return Ok(skipped(at));
    }

    // No row counts, values or engine text: the owner's count would disclose rows other
    // viewers cannot see.
    audit::emit(
        &st.audit,
        ctx,
        audit::REFRESH,
        wb.id,
        wb.version,
        json!({
            "via": via,
            "status": if ok { "ok" } else { "failed" },
            "tabs": tabs,
            "failed_tabs": failures.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
        }),
    );
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(mode: RefreshMode, pins: &[(&str, i64)]) -> OpenAt {
        OpenAt {
            mode,
            point: Some(RefreshPoint {
                pins: pins.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                at: Utc::now(),
                by: Uuid::nil(),
                via: RefreshVia::Update,
            }),
        }
    }

    #[test]
    fn a_known_key_reads_the_points_snapshot_an_unknown_one_the_latest() {
        let o = at(RefreshMode::Manual, &[("c.s.orders", 1)]);
        let p = choose_primary(&o, Some(("c.s.orders".into(), 9)));
        assert!(p.at_point && p.pins["c.s.orders"] == 1 && p.warnings.is_empty());
        let p = choose_primary(&o, Some(("c.s.other".into(), 9)));
        assert!(!p.at_point && p.pins["c.s.other"] == 9);
        assert_eq!(p.warnings[0].code, TabWarningCode::PointPartial);
    }

    #[test]
    fn no_point_or_on_open_reads_the_latest_without_a_warning() {
        let none = OpenAt {
            mode: RefreshMode::OnOpen,
            point: None,
        };
        let p = choose_primary(&none, Some(("k".into(), 5)));
        assert!(!p.at_point && p.pins["k"] == 5 && p.warnings.is_empty());
        assert!(choose_primary(&none, None).warnings.is_empty());
        let manual = OpenAt {
            mode: RefreshMode::Manual,
            point: None,
        };
        let p = choose_primary(&manual, None);
        assert_eq!(p.warnings[0].code, TabWarningCode::LiveSource);
    }

    #[test]
    fn lookups_follow_the_point_but_only_when_the_source_did() {
        let o = at(RefreshMode::Manual, &[("a", 1)]);
        let latest: BTreeMap<_, _> = [("a".to_string(), 9), ("b".to_string(), 8)].into();
        let (pins, w) = choose_lookups(&o, true, latest.clone(), false);
        assert_eq!((pins["a"], pins["b"]), (1, 8));
        assert_eq!(w.unwrap().code, TabWarningCode::PointPartial);
        assert!(choose_lookups(&o, true, latest.clone(), true).1.is_none());
        let (pins, w) = choose_lookups(&o, false, latest, false);
        assert_eq!(pins["a"], 9);
        assert!(w.is_none());
    }
}
