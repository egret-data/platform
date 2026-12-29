//! S2 sheet-tab cell routes: apply ops and read a range (spec §6.2, §6.3, §7.1), and the
//! sheet-tab branch of `open` (spec §7.1). Recalculation is server-only (decision O1).
//!
//! A request takes the viewer's model from the cache (`(workbook, rev, viewer, session)`) or
//! builds it from the stored contents, then works on it on a blocking thread under the
//! evaluation time cap. A failed request drops the model; a saved one goes back under the new
//! rev, so the next keystroke does not rebuild.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::HttpBody;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::header::{CONTENT_LENGTH, ETAG};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use egret_core::authz::require_object;
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::audit;
use crate::coedit::commit::Together;
use crate::coedit::log;
use crate::coedit::steps::{steps_of, Step};
use crate::collab::dto::EditMode;
use crate::collab::lease::{self, LeaseCheck};
use crate::collab::routes_edit::{lease_refused, write_guard};
use crate::dto::{
    ApplyOpsRequest, ApplyOpsResponse, CellOp, CellRange, ExtractBlock, LinkedBlock,
    OpenTabResponse, PivotsRunRequest, PivotsRunResponse, ReadCellsRequest, ReadCellsResponse,
    RefreshMode, SheetCell, SheetObject, SheetSnapshot, SheetTab, TabKind, TabMerges, TabObjects,
    ValidationError, Workbook,
};
use crate::extract::{links, write};
use crate::pivot_engine::{self, NoKeys, Placed, PreparedPivots, Wait, Want};
use crate::routes::{CELLS_BODY_LIMIT_BYTES, SHEETS_BODY_LIMIT_BYTES};
use crate::routes_extract::{self, ExtractRefused, Prepared};
use crate::routes_workbook::{
    domain, etag, find_tab, if_match, probe_source, read_json, readable_workbook, resolve,
    session_error, SheetsApiState, SheetsHttpError, SheetsResult, PERM_WRITE,
};
use crate::session::SessionClaims;
use crate::settings;
use crate::sheet::cache::CacheKey;
use crate::sheet::cond_ops;
use crate::sheet::content::{self, Grid};
use crate::sheet::gate::{EvalGate, GateError};
use crate::sheet::large_body::{self, Place};
use crate::sheet::model::{SheetModel, SNAPSHOT_MAX_CELLS};
use crate::sheet::ops::{self, OpFailure};
use crate::sheet::RELOAD_OVER;
use crate::store::{self, NewContent, UpdateOutcome};

pub(crate) const DATA_TAB: &str = "This is a data tab; edit its cells in the source";

fn internal(msg: impl std::fmt::Display) -> ApiError<SheetsHttpError> {
    Error::Internal(anyhow::anyhow!("sheet tab: {msg}")).into()
}

/// The sheet tabs of a workbook (key, name, grid) in doc order, from the stored contents.
///
/// The row in `wb` and the contents are two reads: a save in between may prune a content `wb`
/// still names (an autosave coalesced into the same version). Then the answer is
/// [`moved_on`]'s 409, never a 500; a content missing while the row is unchanged stays an
/// internal error.
pub(crate) async fn load_grids(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
) -> SheetsResult<Vec<(String, String, Grid)>> {
    let sheets: Vec<&SheetTab> = wb
        .doc
        .tabs
        .iter()
        .filter(|t| t.kind == TabKind::Sheet)
        .collect();
    // A sheet tab with no content ref is an empty grid: the host sheet an upgrade (G2) creates
    // for a migrated tab has none until its first edit stores one.
    let mut hashes = Vec::with_capacity(sheets.len());
    for t in &sheets {
        let h = match t.content.as_deref() {
            None => None,
            Some(r) => Some(
                content::parse_ref(r)
                    .ok_or_else(|| internal(format!("tab {} has a bad content ref", t.key)))?,
            ),
        };
        hashes.push(h);
    }
    let wanted: Vec<_> = hashes.iter().flatten().cloned().collect();
    let stored = store::load_contents(&st.db, wb.id, &wanted).await?;
    if let Some((t, _)) = sheets.iter().zip(&hashes).find(|(_, h)| {
        h.as_ref()
            .is_some_and(|h| !stored.iter().any(|(k, _)| k == h))
    }) {
        return Err(missing_content(st, ctx, wb, &t.key).await);
    }
    sheets
        .iter()
        .zip(&hashes)
        .map(|(t, h)| {
            let grid = match h {
                None => Grid::default(),
                Some(h) => {
                    let c = stored
                        .iter()
                        .find(|(k, _)| k == h)
                        .map(|(_, c)| c)
                        .ok_or_else(|| internal(format!("content of tab {} is missing", t.key)))?;
                    Grid::from_content(c).map_err(|e| internal(e.0))?
                }
            };
            Ok((t.key.clone(), t.name.clone(), grid))
        })
        .collect()
}

/// A content of `wb` was not found: 409 when the workbook moved on since `wb` was read (prune
/// and rev bump commit together under the row lock, so the row read now shows it), 404 when it
/// is gone, else the internal error it always was.
async fn missing_content(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
) -> ApiError<SheetsHttpError> {
    match store::get(&st.db, ctx.workspace_id, wb.id).await {
        Ok(Some(now)) if now.rev == wb.rev => internal(format!("content of tab {tab} is missing")),
        // A read has no write id: `applied` is for the write routes, which answer through
        // [`stale_write`].
        Ok(Some(now)) => domain(SheetsHttpError::VersionConflict {
            current_rev: now.rev,
            applied: false,
        }),
        Ok(None) => Error::NotFound("sheet".into()).into(),
        Err(e) => e.into(),
    }
}

/// The answer to a write made on a workbook that moved on (stale `If-Match`, or a content a save
/// pruned since the row was read): the lease answers first (S5 spec §4.5), then `version_conflict`
/// with whether this very write was the last accepted one.
async fn stale_write(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    guard: &lease::WriteGuard,
    current_rev: i64,
) -> ApiError<SheetsHttpError> {
    let (check, row) = match lease::peek(&st.db, id, guard).await {
        Ok(p) => p,
        Err(e) => return e.into(),
    };
    if !check.accepts() {
        let lost = check == LeaseCheck::Lost;
        return lease_refused(st, ctx, id, row, lost).await;
    }
    match store::write_applied(&st.db, id, guard).await {
        Ok(applied) => domain(SheetsHttpError::VersionConflict {
            current_rev,
            applied,
        }),
        Err(e) => e.into(),
    }
}

/// [`stale_write`], or where people edit together, which has no lease, the bare conflict that
/// the commit tries again.
async fn moved(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    guard: &lease::WriteGuard,
    current_rev: i64,
    together: bool,
) -> ApiError<SheetsHttpError> {
    match together {
        true => domain(SheetsHttpError::VersionConflict {
            current_rev,
            applied: false,
        }),
        false => stale_write(st, ctx, id, guard, current_rev).await,
    }
}

/// Whether `e` says the workbook moved on since its row was read (see [`load_grids`]).
pub(crate) fn moved_on(e: &ApiError<SheetsHttpError>) -> bool {
    matches!(e, ApiError::Domain(SheetsHttpError::VersionConflict { .. }))
}

/// Run `job` on the viewer's model (cached, or built from `grids`) on a blocking thread under
/// the evaluation time cap. The job hands the model back when it may be cached again.
///
/// The run needs the workbook's permit and a global one ([`EvalGate`]); waiting for them counts
/// against the same cap. The blocking thread keeps its permits, and its model keeps counting
/// toward the cache's byte cap, until it really ends, even after the request answered 503.
///
/// `pivots` are the requester's own, prepared before this (their SQL never runs under the cap):
/// they replace whatever pivots the model showed, and the job gets how each one stands.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn with_model<T, F>(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    key: &CacheKey,
    pins: &BTreeMap<String, i64>,
    session_issued_at: Option<chrono::DateTime<chrono::Utc>>,
    pivots: PreparedPivots,
    job: F,
) -> SheetsResult<T>
where
    T: Send + 'static,
    F: FnOnce(SheetModel, Placed) -> Result<T, String> + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + st.sheets.limits.eval_timeout;
    let permits = st
        .sheets
        .gate
        .acquire(ctx.workspace_id.0, wb.id, deadline)
        .await
        .map_err(gate_error)?;
    let cached = st.sheets.cache.take(key);
    let grids = match cached {
        Some(_) => None,
        None => Some((
            load_grids(st, ctx, wb).await?,
            crate::lift_engine::prepare(st, ctx, wb, pins, deadline.into_std(), session_issued_at)
                .await?,
        )),
    };
    let cache = st.sheets.cache.clone();
    let ran = EvalGate::run_blocking(permits, deadline, move || {
        let mut model = match (cached, grids) {
            (Some(mut m), _) => {
                m.set_lift_deadline(deadline.into_std());
                m
            }
            (None, Some((g, env))) => SheetModel::assemble(g, env)?,
            (None, None) => unreachable!("grids are loaded on a cache miss"),
        };
        let placed = pivots.place(&mut model, None)?;
        let _held = cache.hold(model.approx_bytes());
        model.settle()?;
        pivots.remember(&placed);
        job(model, placed)
    })
    .await
    .map_err(gate_error)?;
    ran.map_err(internal)
}

fn gate_error(e: GateError) -> ApiError<SheetsHttpError> {
    match e {
        // The thread keeps running; its model is dropped when it ends, never cached.
        GateError::Timeout => domain(SheetsHttpError::SheetEvalTimeout),
        GateError::Join(join) => internal(join),
    }
}

/// A session's snapshot pins and its open time (the `NOW()` of its lifts).
pub(crate) type SessionRead = (
    Option<BTreeMap<String, i64>>,
    Option<chrono::DateTime<chrono::Utc>>,
);

/// The session's pins and open time, `None` for both without a session. The snapshots a read
/// evaluates at are [`crate::lift_engine::read_pins`] of these, never these alone.
pub(crate) fn check_session(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    session: Option<&str>,
) -> SheetsResult<SessionRead> {
    if let Some(token) = session {
        let claims = st
            .signer
            .validate(
                token,
                wb.id,
                tab,
                ctx.principal.user_id.0,
                chrono::Utc::now(),
            )
            .map_err(session_error)?;
        let issued_at = claims.issued_at();
        return Ok((Some(claims.snaps), Some(issued_at)));
    }
    Ok((None, None))
}

/// `open` of a sheet tab: a session (no pins: sheet tabs have no source) and the first
/// [`SNAPSHOT_MAX_CELLS`] cells by row, computed for the viewer.
///
/// `opened` is the tab the caller opened, which the audit names: `tab` itself, or a range
/// chart over it (S3 spec §6.2).
pub(crate) async fn open_sheet(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    opened: &SheetTab,
    action: &str,
) -> SheetsResult<OpenTabResponse> {
    let now = chrono::Utc::now();
    let viewer = ctx.principal.user_id.0;
    // A personal Refresh reads the latest data and never the shared point (O7), as on a data tab.
    let at = crate::refresh::point::open_at(st, wb.id, action == audit::REFRESH).await?;
    // One resolution per source for the whole open: the formulas and the headers of the tables.
    let reads = crate::refresh::point::Reads::new(at);
    let crate::lift_engine::LiftPins { pins, warned, .. } =
        crate::lift_engine::lift_pins(st, ctx, wb, &reads).await?;
    let claims = SessionClaims::new(
        wb.id,
        tab.key.clone(),
        viewer,
        wb.version,
        pins.clone(),
        now,
    )
    .for_tab(tab);
    let issued_at = claims.issued_at();
    let session = st.signer.encode(&claims);
    let key = CacheKey::new(wb.id, wb.rev, viewer, Some(&session), &pins);
    let tab_key = tab.key.clone();
    let want = Want::new(&tab.key, Wait::CacheOnly);
    let pivots = pivot_engine::prepare(st, ctx, wb, want, &pins, Some(issued_at)).await?;
    let of_pivots = pivots.clone();
    let (model, snapshot, warnings, placed, waits) = with_model(
        st,
        ctx,
        wb,
        &key,
        &pins,
        Some(issued_at),
        pivots,
        move |m, placed| {
            let snap = m.snapshot(&tab_key, SNAPSHOT_MAX_CELLS);
            let warnings = point_warnings(&m, &tab_key, warned, &of_pivots);
            let waits = of_pivots.waits(&m, &placed, None, &tab_key);
            Ok((m, snap, warnings, placed, waits))
        },
    )
    .await?;
    let sheet = snapshot.ok_or_else(|| internal("opened tab is not in the model"))?;
    st.sheets.cache.put(key, model);
    audit::emit(
        &st.audit,
        ctx,
        action,
        wb.id,
        wb.version,
        json!({ "tab": opened.key, "pinned": false }),
    );
    Ok(OpenTabResponse {
        kind: TabKind::Sheet,
        session: Some(session),
        columns: Vec::new(),
        data_as_of: now,
        pinned: false,
        sheet: Some(sheet),
        viz_source: None,
        // S4 B1: the contract only; B2 fills `stale`, B3 the refresh mode and point.
        stale: Vec::new(),
        warnings,
        refresh_mode: RefreshMode::OnOpen,
        point_at: None,
        objects: object_headers(st, ctx, wb, tab, &reads, &placed, now).await,
        pivots_pending: waits,
    })
}

/// Whether formulas read the same through both lists of data tabs; how a tab is laid out,
/// sorted or filtered does not reach them.
fn same_tables(a: &[SheetTab], b: &[SheetTab]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.name == b.name && a.source == b.source && a.calculated == b.calculated)
}

/// The refresh-point warnings of an opened sheet: those of the data tabs its numbers come from,
/// each sentence once.
fn point_warnings(
    model: &SheetModel,
    tab: &str,
    warned: Vec<crate::lift_engine::WarnedTab>,
    pivots: &PreparedPivots,
) -> Vec<crate::dto::TabWarning> {
    if warned.is_empty() {
        return Vec::new();
    }
    let names: Vec<&str> = warned.iter().map(|e| e.name.as_str()).collect();
    let mut read = model.data_tabs_read(tab, &names);
    // The pivots its numbers come from read their tables too.
    let tabs = model.tabs().iter();
    let refs = pivot_engine::sheet_refs(tabs.map(|t| (t.key.as_str(), t.name.as_str(), &t.grid)));
    let by_pivots = pivots.tables(&pivot_engine::reaches(&refs, tab));
    let fold = crate::sheet::model::fold_tab_name;
    let by_pivots: BTreeSet<String> = by_pivots.iter().map(|n| fold(n)).collect();
    read.extend(
        names
            .iter()
            .filter(|n| by_pivots.contains(&fold(n)))
            .map(|n| n.to_string()),
    );
    let mut out = Vec::new();
    for w in warned
        .into_iter()
        .filter(|e| read.contains(&e.name))
        .flat_map(|e| e.warnings)
    {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The headers of the objects on `tab` for `open` (G2 T4): a table's columns come from a
/// describe of its source as the viewer, so the engine's masks and row filters apply; a
/// failed describe (or a source the viewer cannot resolve) leaves `columns` empty and the
/// sheet still opens. `reads` is what the sheet's own formulas were read at; `placed` is how this
/// viewer's pivots stand.
pub(crate) async fn object_headers(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    reads: &crate::refresh::point::Reads,
    placed: &Placed,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<crate::dto::ObjectHeader> {
    use crate::dto::ObjectHeader;
    /// How many sources are described at once.
    const DESCRIBE_AT_ONCE: usize = 4;
    if tab.objects.is_empty() {
        return Vec::new();
    }
    // `join_all` answers in the order of `tab.objects`; the semaphore lets four describes run at
    // once. Dropping the future (the client left) drops every describe still waiting.
    let gate = tokio::sync::Semaphore::new(DESCRIBE_AT_ONCE);
    let gate = &gate;
    futures_util::future::join_all(tab.objects.iter().map(|obj| async move {
        // `null` for every chart, one that fills its sheet too: `fill_sheet` says that.
        let (footprint, px, fill_sheet, viz_type) = match obj {
            SheetObject::Chart {
                px,
                fill_sheet,
                viz,
                ..
            } => (None, Some(*px), *fill_sheet, Some(viz.viz_type.clone())),
            _ => (
                crate::sheet::objects::footprint(
                    obj,
                    (
                        crate::sheet::content::MAX_ROWS,
                        crate::sheet::content::MAX_COLS,
                    ),
                ),
                None,
                false,
                None,
            ),
        };
        let shown = placed.get(obj.id());
        let footprint = shown.map_or(footprint, |p| Some(p.footprint));
        let (kind, anchor) = match obj {
            SheetObject::Table { anchor, .. } => ("table", *anchor),
            SheetObject::Pivot { anchor, .. } => ("pivot", *anchor),
            SheetObject::Chart { anchor, .. } => ("chart", *anchor),
        };
        let (mut columns, mut data_as_of, mut pinned, mut error) = (Vec::new(), None, false, None);
        if let Some(src) = crate::doc::resolve_source(&wb.doc, obj.id()) {
            let as_tab = src.to_data_tab();
            let _permit = gate.acquire().await.ok();
            match crate::routes_workbook::table_columns_checked(st, ctx, wb, &as_tab, reads).await {
                Ok((cols, pins, point_at)) => {
                    columns = cols;
                    pinned = pins;
                    data_as_of = Some(point_at.unwrap_or(now));
                }
                Err(e) => error = Some(e),
            }
        }
        ObjectHeader {
            id: obj.id().to_string(),
            kind: kind.to_string(),
            name: obj.name().to_string(),
            anchor,
            footprint,
            columns,
            data_as_of,
            pinned,
            px,
            fill_sheet,
            viz_type,
            // A rule names columns: a viewer refused the source gets none.
            // One whose source could not be read now may be refused it too.
            cond_formats: match (obj, error) {
                (SheetObject::Table { cond_formats, .. }, None) => cond_formats.clone(),
                _ => Vec::new(),
            },
            error,
            pivot: shown.map(|p| p.view.clone()),
        }
    }))
    .await
}

/// G3 A6 and C1, before anything is applied: a table over a source new to the document needs a
/// caller who can read it (403 `source_forbidden`, nothing stored), and `auto_cols` sets the
/// table's width to the columns the caller sees, at most 500. The permission is checked before
/// the engine is asked anything (`routes_workbook::probe_source`).
///
/// G7b: a table's rules name its columns, so only who can read the source may change them. The
/// answer has the tables of the request this was checked for; `forget` gets those that are pointed
/// at another source by someone who cannot read the one their rules are about: they lose them.
async fn precheck_sources(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    before: &crate::dto::WorkbookDoc,
    ops: &mut [CellOp],
    forget: &mut BTreeSet<String>,
) -> SheetsResult<BTreeSet<String>> {
    let mut ruled = BTreeSet::new();
    for op in ops.iter() {
        if let CellOp::ObjectUpdate { object, .. } = op {
            if loses_rules(st, ctx, before, object).await {
                forget.insert(object.id().to_string());
            }
        }
        let id = match op {
            CellOp::CondInsert { object, .. }
            | CellOp::CondUpdate { object, .. }
            | CellOp::CondDelete { object, .. }
            | CellOp::CondMove { object, .. } => object.as_deref(),
            CellOp::ObjectUpdate {
                object:
                    SheetObject::Table {
                        id, cond_formats, ..
                    },
                ..
            } if !cond_formats.is_empty() => Some(id.as_str()),
            _ => None,
        };
        let Some(id) = id.filter(|id| !ruled.contains(*id)) else {
            continue;
        };
        // One this request adds is checked as a new table, below.
        if let Some(source) = table_source(before, id) {
            reads_source(st, ctx, source).await?;
            ruled.insert(id.to_string());
        }
    }
    let mut known: Vec<crate::dto::TabSource> =
        crate::source::sources_of(before).cloned().collect();
    for (index, op) in ops.iter_mut().enumerate() {
        let (object, auto) = match op {
            CellOp::ObjectInsert {
                object, auto_cols, ..
            } => (object, *auto_cols),
            CellOp::ObjectUpdate { object, .. } => (object, false),
            _ => continue,
        };
        let SheetObject::Table {
            source,
            size,
            columns,
            calculated,
            ..
        } = object
        else {
            if auto {
                return Err(domain(SheetsHttpError::InvalidOp {
                    index,
                    reason: "auto_cols applies to tables only".into(),
                }));
            }
            continue;
        };
        let new = !known.contains(source);
        if !new && !auto {
            continue;
        }
        let described = crate::routes_workbook::probe_source(st, ctx, source, auto).await?;
        if new {
            known.push(source.clone());
        }
        if auto {
            let cols = described.unwrap_or_default();
            let hidden = |name: &str| columns.iter().any(|c| c.hidden && c.id == name);
            let shown = cols.iter().filter(|c| !hidden(&c.name)).count() + calculated.len();
            if shown == 0 {
                return Err(domain(SheetsHttpError::InvalidOp {
                    index,
                    reason: "The source has no columns to show".into(),
                }));
            }
            size.cols = shown.min(500) as u32;
        }
    }
    Ok(ruled)
}

/// An object as the answer to an edit has it: a table's rules only for one of `ruled`.
fn told(object: &SheetObject, ruled: &BTreeSet<String>) -> SheetObject {
    let mut object = object.clone();
    if !ruled.contains(object.id()) {
        crate::doc::drop_table_rules(&mut object);
    }
    object
}

/// Whether `object`, sent without rules, would carry the stored rules of its table to a source
/// the caller can read from one they cannot: there the header would tell them the rules (G7b).
pub(crate) async fn loses_rules(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    stored: &crate::dto::WorkbookDoc,
    object: &SheetObject,
) -> bool {
    let SheetObject::Table {
        id,
        source,
        cond_formats,
        ..
    } = object
    else {
        return false;
    };
    if !cond_formats.is_empty() || crate::cond_view::rules_of(stored, id).is_empty() {
        return false;
    }
    match table_source(stored, id).filter(|old| *old != source) {
        Some(old) => reads_source(st, ctx, old).await.is_err(),
        None => false,
    }
}

/// The source of table `id` of `doc`.
pub(crate) fn table_source<'a>(
    doc: &'a crate::dto::WorkbookDoc,
    id: &str,
) -> Option<&'a crate::dto::TabSource> {
    let mut objects = doc.tabs.iter().flat_map(|t| &t.objects);
    objects.find_map(|o| match o {
        SheetObject::Table {
            id: own, source, ..
        } if own == id => Some(source),
        _ => None,
    })
}

/// An error unless the engine describes `source` to the caller now.
pub(crate) async fn reads_source(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    source: &crate::dto::TabSource,
) -> SheetsResult<()> {
    use crate::routes_workbook::{describe, source_error};
    let src = crate::source::resolve(&st.db, &*st.pdp, ctx, source).await;
    let src = src.map_err(source_error)?;
    describe(st, ctx, &src, &BTreeMap::new()).await?;
    Ok(())
}

/// Takes the rules of the tables an inverse puts back out of it for a caller who is not known to
/// read their source (G7b). The caller could not send that inverse anyway: a table over a source
/// they may not read is refused.
pub(crate) async fn hide_rules_put_back(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    inverse: &mut [CellOp],
) {
    for op in inverse {
        let CellOp::ObjectInsert { object, .. } = op else {
            continue;
        };
        let SheetObject::Table {
            source,
            cond_formats,
            ..
        } = object
        else {
            continue;
        };
        if !cond_formats.is_empty() && reads_source(st, ctx, source).await.is_err() {
            cond_formats.clear();
        }
    }
}

/// The body of a cells write whose caller may write. Up to the limit of every sheets route it is
/// read as usual. A larger one has to say its size, and nothing of it is read before the lease
/// and the rev are checked and it has a [`Place`], to be kept as long as its ops are.
pub(crate) async fn read_ops_body(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    one_editor: Option<(&Workbook, i64, &lease::WriteGuard)>,
    mut request: Request,
) -> SheetsResult<(Value, Option<Arc<Place>>)> {
    let length = request.headers().get(CONTENT_LENGTH);
    let said = length
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or(0)
        .max(request.body().size_hint().lower());
    if said <= SHEETS_BODY_LIMIT_BYTES as u64 {
        let body = Json::<Value>::from_request(request, st).await;
        return Ok((read_json(body)?, None));
    }
    if said > CELLS_BODY_LIMIT_BYTES as u64 {
        return Err(domain(SheetsHttpError::PayloadTooLarge));
    }
    // Where people edit together there is no lease, and an old rev is moved, not refused.
    if let Some((wb, expected, guard)) = one_editor {
        let (check, row) = lease::peek(&st.db, wb.id, guard).await?;
        if !check.accepts() {
            return Err(lease_refused(st, ctx, wb.id, row, check == LeaseCheck::Lost).await);
        }
        if wb.rev != expected {
            return Err(stale_write(st, ctx, wb.id, guard, wb.rev).await);
        }
    }
    let place = st.sheets.large_bodies.take(ctx.principal.user_id.0);
    let place = place.map_err(|e| domain(SheetsHttpError::TooManyLargeEdits(e)))?;
    DefaultBodyLimit::max(CELLS_BODY_LIMIT_BYTES).apply(&mut request);
    let body = Json::<Value>::from_request(request, st);
    let body = tokio::time::timeout(large_body::READ_TIMEOUT, body)
        .await
        .map_err(|_| domain(SheetsHttpError::BodyTimeout))?;
    Ok((read_json(body)?, Some(place)))
}

/// The answer to a write without `If-Match`: `None` when it has no `base_rev` either, or its body
/// cannot be read, which is 428 as ever.
async fn without_if_match(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    head: i64,
    request: Request,
) -> Option<ApiError<SheetsHttpError>> {
    let headers = request.headers().clone();
    let Json(body) = Json::<Value>::from_request(request, st).await.ok()?;
    if body.get("base_rev").is_none_or(Value::is_null) {
        return None;
    }
    let refused = async {
        let guard = write_guard(ctx, &headers)?;
        let req = ApplyOpsRequest::parse(body)?;
        crate::coedit::check_base(st, ctx.workspace_id, &req, &guard, None, head).await
    };
    // With one editor at a time `check_base` takes no write without `If-Match`.
    let refused = refused.await.err();
    Some(refused.unwrap_or(domain(SheetsHttpError::PreconditionRequired)))
}

/// What the blocking part of an ops request produced. Moved once, never stored.
#[allow(clippy::large_enum_variant)]
enum OpsOutcome {
    Failed(OpFailure),
    PasteBlocked {
        index: usize,
    },
    /// An extract has something in the way.
    Blocked(ExtractBlock),
    Done {
        /// For the co-editing log; empty where one person edits at a time.
        steps: Vec<Step>,
        extract: Option<Prepared>,
        model: SheetModel,
        inverse: Vec<CellOp>,
        changed: Vec<(String, SheetCell)>,
        styles: Vec<crate::dto::CellStyle>,
        contents: Vec<(String, NewContent)>,
        filled: u64,
        extent: (u32, u32),
        extracts: Vec<LinkedBlock>,
        merges: Vec<TabMerges>,
        cond: cond_ops::Outcome,
        objects: ops::ObjectMap,
        object_tabs: BTreeSet<String>,
        objects_changed: usize,
        placed: Placed,
        waits: bool,
        pivot_pastes: Vec<ops::PivotPaste>,
        refs: Option<Arc<pivot_engine::SheetRefs>>,
    },
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells",
    summary = "Apply edit ops to a sheet tab",
    description = "Applies the ops in order and saves (coalescing like PUT). `changed` lists every cell whose input, style, value or format changed, on any sheet tab; a cell on another tab than the path's carries `tab`. Over 20,000 changed cells the list is empty and `reload` is true. An `object_update` that renames a table rewrites `Name[Col]` in every sheet and calculated formula in the same save and answers `reload: true` when it rewrote anything. `copy`, `move`, `fill` and the insert/delete ops shift relative refs; `move` and insert/delete rewrite formulas on every sheet tab that point at the cells; a ref pushed off the sheet or deleted becomes `#REF!`. The `cond_*` ops edit conditional formatting rules and the `band_*` ops alternating colours; inserting, deleting and moving cells carries both along, and `cond_formats` and `banding` then hold the full new lists.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
        ("If-Match" = Option<String>, Header, description = "The workbook rev from the last ETag, quoted or bare. Required unless the body has `base_rev`"),
        ("X-Egret-Sheet-Lease" = Option<Uuid>, Header, description = "S5: the `lease_id` of this tab's edit lease, when it holds one. Malformed: `400 invalid_input`"),
        ("X-Egret-Sheet-Write" = Option<Uuid>, Header, description = "S5: an id the client makes up per write, to tell a repeated write from a new one. Required with `base_rev`. Malformed: `400 invalid_input`"),
    ),
    request_body(content = ApplyOpsRequest, examples(
        ("coedit" = (summary = "Edited together: on rev 4182, without If-Match", value = json!({
            "session": "v1.abc.def", "base_rev": 4182, "client": "0b7e3c1d-52a4-4f0e-9d3b-6a1f2c8e7d90",
            "ops": [{ "op": "set", "r": 11, "c": 2, "input": "=SUM(A1:A9)" },
                    { "op": "clear", "range": { "r0": 4, "c0": 0, "r1": 4, "c1": 3 }, "what": "all" }] }))),
        ("lease" = (summary = "One editor at a time, with If-Match", value = json!({
            "session": "v1.abc.def", "ops": [{ "op": "set", "r": 0, "c": 0, "input": "42" }] }))),
    )),
    responses(
        (status = 200, description = "New rev and version, changed cells and the inverse ops", body = ApplyOpsResponse,
         headers(("ETag" = String, description = "Quoted new workbook rev")),
         examples(
            ("coedit" = (summary = "The example request, after two rows came above and one was deleted", value = json!({
                "rev": 4190, "version": 96,
                "changed": [{ "r": 13, "c": 2, "i": "=SUM(A1:A11)", "v": { "t": "n", "v": "42" }, "f": null, "s": 0 }],
                "styles": [], "inverse": [{ "op": "set", "tab": "s1", "r": 13, "c": 2, "input": "" }],
                "rows": 40, "cols": 6, "reload": false,
                "dropped": [{ "index": 1, "cells": 4, "reason": "deleted",
                              "by": { "id": "9a4c2f10-7b1e-4c7a-8f35-2d90b6e1a4c3", "name": "Lan" } }],
                "rebased": true }))),
         )),
        (status = 400, description = "`invalid_input` (malformed body, more than 500 ops, unknown op named as `ops[i].op`; a rule or alternating colours that break a limit or name a colour, number, range or formula that is not allowed, with the field such as `ops[i].rule.when.a` in `details.field`); `invalid_op` (op `index` cannot apply: `reason`, including a row past the workspace's `sheets.max_sheet_rows`, or a new cell past it on a tab already over a lowered limit; `details.field` names a style value that is not allowed, including a table `styles` entry with `borders` or `num_fmt`, an unknown column id, or `auto_cols` on a non-table or a source with no columns; an extract with nothing to write); `source_missing` (`auto_cols` on a table or query the engine cannot read, such as a table that does not exist; nothing is stored); `extract_not_alone` (`extract`, `extract_update` or `explode` beside another op); `merged_cell` (op `details.index` cuts through part of a merged area, or writes into a hidden cell of one: `details.reason`); `invalid_session`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook; `source_forbidden` (an inserted or updated table reads a source the caller may not read, or SQL without `query:run`; nothing is stored and no column name or count is sent; or an extract of a table the caller may not read); `extract_forbidden` (an extract op without `sheet:export`); `extract_blocked` (an extract op while `sheets.paste_from_data = block`); `session_forbidden` (the session belongs to another user); `paste_blocked` (op `details.index` is a `set_range` with `from_data_tab` and the workspace has `sheets.paste_from_data = block`, or a `copy` of cells of a pivot, whose values are data too; nothing is written. Advisory for `set_range`: `from_data_tab` is declared by the client, the server does not detect where pasted values came from)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 409, description = "`extract_review_changed`: what the extract's preview showed is no longer true; `extract_target_not_empty` (`details.range`); `extract_source_gone`: the linked table is no longer in the workbook. `version_conflict`: the workbook changed since it was read (`details.current_version`; `details.applied`: true when this request's `X-Egret-Sheet-Write` was the last accepted write and it was yours, so a retry can stop); `object_overlap` (one body for every cause: `details {index, object, reason}`, `object` null when filled cells, merged cells or other alternating colours are the cause, message equal to `reason`): an op or object would cut across a table or pivot (`That would overlap the pivot \"Pivot 1\" (A1:F40). Move the pivot or pick another place.`), a chart that fills its sheet, a merge, or filled cells; nothing is stored; `doc_schema`: an object op on a schema-1 document while the server keeps documents at schema 1 (`Objects are not enabled on this server yet`); a stored schema-2 document keeps taking object ops at switch 1; `edit_locked`: someone else is editing this workbook (`details.state`); `edit_lost`: this tab no longer holds the lease (`details.state`). With `base_rev`: `op_rejected` (`details` is an `OpRejected`): the batch does not fit what others changed since, and none of it was made; `version_too_old` (`details.current_rev`): `base_rev` is too old, or a version was restored since; `coedit_full` (`details.limit`): that many people are editing; `coedit_off`: one person edits at a time here, so `If-Match` is needed", body = ErrorBody,
         examples(
            ("op_rejected" = (summary = "Someone changed the same object", value = json!({
                "error": "Lan changed this at the same time. Your change was not made.",
                "code": "op_rejected", "details": { "index": 2, "reason": "changed",
                    "by": { "id": "9a4c2f10-7b1e-4c7a-8f35-2d90b6e1a4c3", "name": "Lan" } } }))),
            ("version_too_old" = (summary = "base_rev is not in the log", value = json!({
                "error": "This change is based on an old state of the workbook. Reload and enter it again.",
                "code": "version_too_old", "details": { "current_rev": 9120 } }))),
            ("coedit_full" = (summary = "20 people are editing", value = json!({
                "error": "20 people are editing. You can read along; editing opens when someone stops.",
                "code": "coedit_full", "details": { "limit": 20 } }))),
            ("coedit_off" = (summary = "base_rev without If-Match, one editor at a time", value = json!({
                "error": "Editing together is off. Reload the page to continue.",
                "code": "coedit_off", "details": {} }))),
         )),
        (status = 410, description = "Session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 413, description = "`extract_too_large` (`details {cells, limit}`, or `details {max_bytes}` when its texts are over 16 MB together); `sheet_too_large` with `details.kind`, `limit` and `would`: `kind: filled` (over the workbook's filled-cell limit `sheets.max_cells`) or `kind: touched` (over 100,000 cells touched by one request); `payload_too_large`: a body over about 1 MB that does not say its size (`Content-Length`), or any over 20 MB", body = ErrorBody),
        (status = 408, description = "`body_timeout`: a body over about 1 MB took more than 2 minutes to arrive", body = ErrorBody),
        (status = 428, description = "`precondition_required`: If-Match is missing, and so is `base_rev`", body = ErrorBody),
        (status = 429, description = "`too_many_large_edits`: a body over about 1 MB while the caller's last one is not finished, or while the server has 2 going. It is read only after the permission, the lease and the rev are checked", body = ErrorBody),
        (status = 501, description = "`not_implemented`: an `undo` on an old `base_rev` where the workbook is edited together: part of the contract, not built yet; nothing is written", body = ErrorBody,
         examples(("not_implemented" = (value = json!({ "error": "not implemented yet", "code": "not_implemented" }))))),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); calculation took too long (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn apply_ops(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(ws_settings): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
    request: Request,
) -> SheetsResult<Response> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    if wb.deleted_at.is_some() {
        return Err(Error::NotFound("sheet".into()).into());
    }
    let mode = crate::coedit::mode(&ws_settings, st.sheets.coedit_ready, st.sheets.doc_schema);
    if mode == EditMode::Coedit {
        return crate::coedit::commit::commit(&st, &ctx, &ws_settings, &wb, &tab, request).await;
    }
    let expected = match if_match(request.headers()) {
        Err(ApiError::Domain(e @ SheetsHttpError::PreconditionRequired)) => {
            return Err(without_if_match(&st, &ctx, wb.rev, request)
                .await
                .unwrap_or(domain(e)))
        }
        rev => rev?,
    };
    let guard = write_guard(&ctx, request.headers())?;
    // `place` is held to the end of the request, whose own copy of the ops lives as long.
    let one_editor = Some((&wb, expected, &guard));
    let (body, place) = read_ops_body(&st, &ctx, one_editor, request).await?;
    let mut req = ApplyOpsRequest::parse(body)?;
    let rev = Some(expected);
    crate::coedit::check_base(&st, ctx.workspace_id, &req, &guard, rev, wb.rev).await?;
    if req.ops.iter().any(CellOp::is_sheet_op) {
        if let Some(index) = req.ops.iter().position(|op| !op.is_sheet_op()) {
            return Err(domain(SheetsHttpError::InvalidOp {
                index,
                reason: "A sheet op must be sent alone".into(),
            }));
        }
        find_tab(&wb.doc, &tab)?;
        return apply_sheet_ops(
            &st,
            &ctx,
            &ws_settings,
            &wb,
            expected,
            &guard,
            req,
            &tab,
            None,
        )
        .await;
    }
    if req.ops.len() > 1 && req.ops.iter().any(CellOp::reads_source) {
        return Err(domain(SheetsHttpError::Extract(ExtractRefused::NotAlone)));
    }
    let mut forget = BTreeSet::new();
    let ready = ready_ops(
        &st,
        &ctx,
        &wb,
        &tab,
        &mut req,
        &mut forget,
        expected,
        &guard,
    )
    .await?;
    write_cells(
        &st,
        &ctx,
        &ws_settings,
        &wb,
        expected,
        &guard,
        req,
        &tab,
        ready,
        forget,
        place,
        None,
        None,
    )
    .await
}

/// What the checks before a write found.
pub(crate) struct Ready {
    pins: Option<BTreeMap<String, i64>>,
    issued_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Tables whose rules the answer may name.
    ruled: BTreeSet<String>,
}

/// The checks of a cells write against the workbook as stored: the path's sheet, the session, the
/// sealed links and the sources. `forget` gets the tables that lose their rules.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ready_ops(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    req: &mut ApplyOpsRequest,
    forget: &mut BTreeSet<String>,
    expected: i64,
    guard: &lease::WriteGuard,
) -> SheetsResult<Ready> {
    let path_tab = find_tab(&wb.doc, tab)?;
    let path_tab = &*path_tab;
    let (pins, issued_at) = check_session(st, ctx, wb, tab, req.session.as_deref())?;
    if path_tab.kind == TabKind::Data {
        return Err(domain(SheetsHttpError::InvalidOp {
            index: 0,
            reason: DATA_TAB.into(),
        }));
    }
    if wb.rev != expected {
        return Err(stale_write(st, ctx, wb.id, guard, wb.rev).await);
    }
    let viewer = ctx.principal.user_id.0;
    if let Err(index) = links::unseal(&mut req.ops, tab, &st.signer, wb.id, viewer) {
        return Err(domain(SheetsHttpError::InvalidOp {
            index,
            reason: "Only undoing your own change on this sheet can put this link back".into(),
        }));
    }
    // Object ops need a schema-2 document: one that is stored as such, or any document at
    // switch 2 (`sheets.doc_schema`).
    if !crate::routes_workbook::objects_allowed(st, &wb.doc)
        && req.ops.iter().any(ops::is_object_op)
    {
        return Err(domain(SheetsHttpError::DocSchema));
    }
    let ruled = precheck_sources(st, ctx, &wb.doc, &mut req.ops, forget).await?;
    Ok(Ready {
        pins,
        issued_at,
        ruled,
    })
}

/// Applies the checked ops to `wb`, the workbook at rev `expected`, saves and answers. With
/// `together` the write is of a workbook people edit together: it takes no lease, is logged, and
/// its lane is left once it is stored.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_cells(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    ws_settings: &settings::SheetsSettings,
    wb: &Workbook,
    expected: i64,
    guard: &lease::WriteGuard,
    req: ApplyOpsRequest,
    tab: &str,
    ready: Ready,
    forget: BTreeSet<String>,
    place: Option<Arc<Place>>,
    together: Option<Together>,
    read: Option<routes_extract::Prepared>,
) -> SheetsResult<Response> {
    let Ready {
        pins,
        issued_at,
        ruled,
    } = ready;
    let id = wb.id;
    let viewer = ctx.principal.user_id.0;
    let path_tab = find_tab(&wb.doc, tab)?;
    let path_tab = &*path_tab;
    let logged = together.is_some();
    let paste_allowed = ws_settings.paste_allowed();
    if !paste_allowed {
        if let Some(index) = ops::first_data_paste(&req.ops) {
            return Err(domain(SheetsHttpError::PasteBlocked { index }));
        }
    }
    let extract = match (req.ops.first().filter(|op| op.reads_source()), read) {
        (Some(_), Some(read)) => {
            read.still_allowed(st, ctx, wb, ws_settings).await?;
            Some(read)
        }
        (Some(op), None) => {
            Some(routes_extract::prepare(st, ctx, wb, path_tab, op, guard, ws_settings).await?)
        }
        (None, _) => None,
    };
    let limits = st.sheets.limits;
    let max_filled_cells = limits.max_filled_cells.min(ws_settings.max_cells);
    let max_rows = ws_settings.max_sheet_rows.min(content::MAX_ROWS);
    let touched = ops::cells_touched(&req.ops);
    let covered = ops::cells_covered(&req.ops);
    if covered > limits.max_cells_per_request {
        return Err(domain(SheetsHttpError::TooManyCellsTouched {
            limit: limits.max_cells_per_request,
            would: covered,
        }));
    }

    let held = pins;
    let pins = crate::lift_engine::read_pins(st, ctx, wb, held.clone()).await?;
    let key = CacheKey::new(wb.id, wb.rev, viewer, req.session.as_deref(), &pins);
    let data_tabs: BTreeSet<String> = crate::doc::data_sources(&wb.doc)
        .iter()
        .map(|t| t.key.clone())
        .collect();
    let names: BTreeMap<String, String> = wb
        .doc
        .tabs
        .iter()
        .map(|t| (t.key.clone(), t.name.clone()))
        .collect();
    // The merge check reads the objects live from `object_map` (G2 join).
    let footprints: BTreeMap<String, Vec<(String, CellRange)>> = BTreeMap::new();
    let op_list = req.ops.clone();
    let path_key = tab.to_string();
    let mut object_map: ops::ObjectMap = wb
        .doc
        .tabs
        .iter()
        .filter(|t| t.kind == TabKind::Sheet)
        .map(|t| (t.key.clone(), t.objects.clone()))
        .collect();
    // The pivots are ready before the evaluation deadline starts.
    let want = Want {
        also: pivot_engine::sheets_of_ops(&req.ops, &wb.doc),
        ..Want::new(tab, Wait::UpTo(pivot_engine::EDIT_WAIT))
    };
    let pivots = match pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await {
        Err(ApiError::Domain(SheetsHttpError::VersionConflict { current_rev, .. })) => {
            return Err(moved(st, ctx, id, guard, current_rev, logged).await)
        }
        done => done?,
    };
    let (edited, pivots_after) = (pivots.clone(), pivots.clone());
    let deadline = std::time::Instant::now() + st.sheets.limits.eval_timeout;
    let handle = tokio::runtime::Handle::current();
    let (st2, ctx2, mut after) = (st.clone(), ctx.clone(), wb.clone());
    let kept = place.clone();
    let outcome = with_model(
        st,
        ctx,
        wb,
        &key,
        &pins,
        issued_at,
        pivots,
        move |mut model, before_edit| {
            // The ops live until this thread ends, also when the request already answered 503.
            let _kept = kept;
            let mut values: BTreeMap<String, BTreeMap<(u32, u32), String>> = BTreeMap::new();
            for (src_tab, range) in ops::value_sources(&op_list) {
                values
                    .entry(src_tab.clone())
                    .or_default()
                    .extend(model.value_inputs(&src_tab, range));
            }
            let by_cell = |op: &CellOp| matches!(op, CellOp::PivotToggle { at: Some(_), .. });
            let mut seen = edited.for_ops(&before_edit, op_list.iter().any(by_cell));
            // The value of a formula over a pivot is the pivot's data like its cells.
            seen.derived = model.resting_on_pivots(&ops::value_sources(&op_list));
            for (tab, range) in ops::pivot_sources(&op_list, &names) {
                for (id, cells) in model.pivot_cells(&tab, range) {
                    seen.cells.entry(id).or_default().extend(cells);
                }
            }
            let env = ops::Env {
                data_tabs: &data_tabs,
                names: &names,
                values: &values,
                max_rows,
                footprints: &footprints,
                pivots: &seen,
            };
            let applied = {
                let mut grids = model.grids_mut();
                match &extract {
                    Some(x) => {
                        let (cells, how) = (&x.cells, &x.how);
                        match write::apply(&mut grids, &env, &path_key, cells, how, &mut object_map)
                        {
                            Ok(a) => Ok(a),
                            Err(write::Refused::Op(f)) => Err(f),
                            Err(write::Refused::Blocked(b)) => return Ok(OpsOutcome::Blocked(b)),
                        }
                    }
                    None => ops::apply_in(&mut grids, &env, &path_key, &op_list, &mut object_map),
                }
            };
            let applied = match applied {
                Ok(a) => a,
                Err(f) => return Ok(OpsOutcome::Failed(f)),
            };
            // Values of a pivot are data like those of a table.
            if let Some(p) = applied.pivot_pastes.first().filter(|_| !paste_allowed) {
                return Ok(OpsOutcome::PasteBlocked { index: p.index });
            }
            // The formulas of this request read the tables it leaves behind, not those it found.
            // `precheck_sources` has checked that the caller may read every source new to the
            // document; the queries run as the caller like all lifts.
            let before = crate::doc::data_sources(&after.doc);
            for t in &mut after.doc.tabs {
                if let Some(list) = object_map.get(&t.key) {
                    t.objects.clone_from(list);
                }
            }
            if !same_tables(&before, &crate::doc::data_sources(&after.doc))
                && model.names_data_tabs()
            {
                let env = handle
                    .block_on(tokio::time::timeout_at(deadline.into(), async {
                        let pins = crate::lift_engine::read_pins(&st2, &ctx2, &after, held).await?;
                        crate::lift_engine::prepare(&st2, &ctx2, &after, &pins, deadline, issued_at)
                            .await
                    }))
                    .map_err(|_| "reading the edited tables ran out of time".to_string())?
                    .map_err(|_| "the edited tables could not be read".to_string())?;
                model.replace_env(env)?;
            }
            // The edit may have made room for a pivot, taken it, moved it or changed it.
            let placed = edited.place(&mut model, Some(&after.doc))?;
            let (changed, styles) = model.sync(&applied.touched)?;
            let waits = edited.waits(&model, &placed, Some(&after.doc), &path_key);
            let refs = pivot_engine::has_pivots(&after.doc).then(|| {
                let tabs = model.tabs().iter();
                let grids = tabs.map(|t| (t.key.as_str(), t.name.as_str(), &t.grid));
                Arc::new(pivot_engine::sheet_refs(grids))
            });
            let contents = model
                .tabs()
                .iter()
                .filter(|t| applied.tabs.contains(&t.key))
                .map(|t| {
                    (
                        t.key.clone(),
                        NewContent::of(t.grid.to_content(), t.grid.filled()),
                    )
                })
                .collect();
            let extent = model.tab(&path_key).map_or((0, 0), |t| t.grid.extent());
            let extracts = model
                .tab(&path_key)
                .map(|t| t.grid.extracts.iter().map(Into::into).collect())
                .unwrap_or_default();
            let merges = model
                .tabs()
                .iter()
                .filter(|t| applied.merges.contains(&t.key))
                .map(|t| TabMerges {
                    tab: t.key.clone(),
                    ranges: t.grid.merges.clone(),
                })
                .collect();
            let cond = cond_ops::Outcome::of(model.tabs(), &applied);
            // Only sheet ops read the documents before and after.
            let steps = if logged {
                steps_of(&op_list, &applied, &after.doc, &after.doc)
            } else {
                Vec::new()
            };
            Ok(OpsOutcome::Done {
                steps,
                extract,
                extracts,
                merges,
                cond,
                filled: model.filled(),
                model,
                inverse: applied.inverse,
                changed,
                styles,
                contents,
                extent,
                objects: object_map,
                object_tabs: applied.object_tabs,
                objects_changed: applied.objects_changed,
                placed,
                waits,
                pivot_pastes: applied.pivot_pastes,
                refs,
            })
        },
    )
    .await;
    // The content a save pruned since the row was read: a stale write like any other.
    let outcome = match outcome {
        Err(ApiError::Domain(SheetsHttpError::VersionConflict { current_rev, .. })) => {
            return Err(moved(st, ctx, id, guard, current_rev, logged).await)
        }
        done => done?,
    };
    let OpsOutcome::Done {
        extract,
        model,
        inverse,
        steps,
        changed,
        styles,
        contents,
        filled,
        extent,
        extracts,
        merges,
        cond,
        objects: mut object_map,
        object_tabs,
        objects_changed,
        placed,
        waits,
        pivot_pastes,
        refs,
    } = outcome
    else {
        let f = match outcome {
            OpsOutcome::Failed(f) => f,
            OpsOutcome::PasteBlocked { index } => {
                return Err(domain(SheetsHttpError::PasteBlocked { index }))
            }
            OpsOutcome::Blocked(b) => return Err(domain(routes_extract::blocked(&b))),
            OpsOutcome::Done { .. } => unreachable!("matched above"),
        };
        return Err(domain(match f {
            OpFailure::Invalid { index, reason } => SheetsHttpError::InvalidOp { index, reason },
            OpFailure::Field {
                index,
                field,
                reason,
            } => SheetsHttpError::InvalidOpField {
                index,
                field,
                reason,
            },
            OpFailure::Input { field, reason } => {
                SheetsHttpError::Validation(ValidationError::new(field, reason))
            }
            OpFailure::Merged { index, reason } => SheetsHttpError::MergedCell { index, reason },
            OpFailure::ObjectOverlap {
                index,
                object,
                reason,
            } => SheetsHttpError::ObjectOverlap {
                index,
                object,
                reason,
            },
        }));
    };
    if filled > max_filled_cells {
        return Err(domain(SheetsHttpError::SheetTooLarge {
            limit: max_filled_cells,
            would: filled,
        }));
    }

    for o in object_map.values_mut().flatten() {
        if forget.contains(o.id()) {
            crate::doc::drop_table_rules(o);
        }
    }
    let mut doc = wb.doc.clone();
    for t in doc.tabs.iter_mut().filter(|t| object_tabs.contains(&t.key)) {
        if let Some(list) = object_map.get(&t.key) {
            t.objects = list.clone();
        }
    }
    for (key, c) in &contents {
        if let Some(t) = doc.tabs.iter_mut().find(|t| &t.key == key) {
            t.content = Some(content::content_ref(&c.hash));
        }
    }
    // Object ops store sources and definitions: the same SQL-authoring permission and document
    // validation as a PUT, before anything is stored.
    if !object_tabs.is_empty() {
        crate::source::require_sql_authoring(&*st.pdp, ctx, &doc, Some(&wb.doc)).await?;
        let relaxed = crate::doc::Limits {
            max_calc_columns: usize::MAX,
            ..ws_settings.doc_limits()
        };
        crate::doc::validate_with(&doc, &relaxed)
            .map_err(|e| domain(SheetsHttpError::Validation(e)))?;
        // The calculated-column cap, as a PUT applies it (a lowered cap blocks only additions).
        crate::doc::check_calc_columns(&doc, Some(&wb.doc), ws_settings.max_calc_columns)
            .map_err(|e| domain(SheetsHttpError::Validation(e)))?;
    }
    let new: Vec<NewContent> = contents.into_iter().map(|(_, c)| c).collect();
    // Objects that already have the place they are sent to (G5): nothing to save, no new version.
    let orders = |op: &CellOp| matches!(op, CellOp::ObjectOrder { .. });
    let unchanged = inverse.is_empty() && req.ops.iter().all(orders);
    let mut inverse = inverse;
    let mut lane = None;
    let mut dropped = Vec::new();
    let mut rebased = false;
    let mut write = None;
    if let Some(t) = together {
        (lane, dropped, rebased) = (Some(t.lane), t.dropped, t.rebased);
        // The log keeps what the writer is answered, so both are made ready before the save.
        hide_rules_put_back(st, ctx, &mut inverse).await;
        links::seal(&mut inverse, &st.signer, wb.id, viewer);
        write = Some(log::Write {
            client: t.client,
            write_id: t.write_id,
            steps,
            inverse: inverse.clone(),
            rows: extent.0,
            cols: extent.1,
        });
    }
    let (saved, rewrote, attach) = if unchanged {
        if !logged {
            let (check, row) = lease::peek(&st.db, wb.id, guard).await?;
            if !check.accepts() {
                let lost = check == LeaseCheck::Lost;
                return Err(lease_refused(st, ctx, id, row, lost).await);
            }
        }
        (UpdateOutcome::Updated(wb.clone()), false, Vec::new())
    } else {
        // S5 B6: the threads move in the same transaction; their undo ends the inverse.
        store::update_contents_placed(
            &st.db,
            ctx.workspace_id,
            id,
            guard,
            &doc,
            expected,
            &new,
            ops::moves_layout(&req.ops),
            cond.changed(),
            &req.ops,
            tab,
            write.as_ref(),
        )
        .await?
    };
    drop(lane);
    inverse.extend(attach);
    if !logged {
        hide_rules_put_back(st, ctx, &mut inverse).await;
        links::seal(&mut inverse, &st.signer, wb.id, viewer);
    }
    let saved = match saved {
        UpdateOutcome::Updated(w) => w,
        UpdateOutcome::NotFound => return Err(Error::NotFound("sheet".into()).into()),
        UpdateOutcome::CoeditOff => return Err(domain(SheetsHttpError::CoeditOff)),
        UpdateOutcome::CoeditFull => return Err(domain(SheetsHttpError::CoeditFull)),
        UpdateOutcome::VersionConflict {
            current_rev,
            applied,
        } => {
            return Err(domain(SheetsHttpError::VersionConflict {
                current_rev,
                applied,
            }))
        }
        UpdateOutcome::Locked(row) => return Err(lease_refused(st, ctx, id, row, false).await),
        UpdateOutcome::Lost(row) => return Err(lease_refused(st, ctx, id, row, true).await),
        UpdateOutcome::SheetTooLarge { limit, would } => {
            return Err(domain(SheetsHttpError::SheetTooLarge { limit, would }))
        }
        UpdateOutcome::Invalid(e) => return Err(domain(SheetsHttpError::Validation(e))),
        UpdateOutcome::ObjectOverlap { index, message } => {
            return Err(domain(SheetsHttpError::ObjectOverlap {
                index,
                object: None,
                reason: message,
            }))
        }
    };
    // A rename rewrote formulas the model still holds in their old form, and a table that came,
    // went or changed is not what the model's lifts know: it must not be reused.
    let same_sources = crate::doc::data_sources(&wb.doc) == crate::doc::data_sources(&saved.doc);
    if !rewrote && same_sources {
        st.sheets.cache.put(
            CacheKey::new(saved.id, saved.rev, viewer, req.session.as_deref(), &pins),
            model,
        );
    }
    pivots_after.remember(&placed);
    let headers = match refs {
        // A rename rewrote formulas, so what they point at is read again next time.
        Some(refs) => {
            let sheets = pivot_engine::reaches(&refs, tab);
            if !rewrote {
                let memory = &st.sheets.viz.pivots;
                memory.remember_refs(saved.id, saved.rev, refs);
            }
            let reads_pivot = saved.doc.tabs.iter().any(|t| {
                sheets.contains(&t.key) && t.objects.iter().any(|o| placed.contains_key(o.id()))
            });
            // The edit is saved: nothing from here on may fail the request.
            let at = match reads_pivot {
                true => crate::refresh::point::open_at(st, id, false).await.ok(),
                false => None,
            };
            if let (Some(at), Ok(path_tab)) = (at, find_tab(&saved.doc, tab)) {
                let reads = crate::refresh::point::Reads::held(at, pins.clone());
                let now = issued_at.unwrap_or_else(chrono::Utc::now);
                object_headers(st, ctx, &saved, &path_tab, &reads, &placed, now).await
            } else {
                Vec::new()
            }
        }
        None => Vec::new(),
    };
    let (action, detail) = match &extract {
        Some(x) => x.audit(tab),
        None => {
            let mut detail = json!({ "tab": tab, "ops": req.ops.len(), "cells_touched": touched });
            if objects_changed > 0 {
                detail["objects_changed"] = json!(objects_changed);
            }
            cond.audit(&mut detail);
            (audit::UPDATE, detail)
        }
    };
    if !unchanged {
        audit::emit(&st.audit, ctx, action, saved.id, saved.version, detail);
    }
    let from_pivots = pivot_pastes
        .iter()
        .map(|p| (p.tab.as_str(), p.pivot.as_str(), p.cells));
    for (paste_tab, from, cells) in ops::data_pastes(&req.ops, tab)
        .into_iter()
        .chain(from_pivots)
    {
        audit::emit(
            &st.audit,
            ctx,
            audit::PASTE,
            saved.id,
            saved.version,
            json!({ "tab": paste_tab, "from_data_tab": from, "cells": cells }),
        );
    }

    let reload = rewrote || changed.len() > RELOAD_OVER;
    let changed = if reload {
        Vec::new()
    } else {
        changed
            .into_iter()
            .map(|(key, mut cell)| {
                cell.tab = (key != tab).then_some(key);
                cell
            })
            .collect()
    };
    let body = ApplyOpsResponse {
        rev: saved.rev,
        version: saved.version,
        changed,
        styles: if reload { Vec::new() } else { styles },
        inverse,
        rows: extent.0,
        cols: extent.1,
        reload,
        merges,
        objects: object_tabs
            .iter()
            .filter_map(|k| {
                // After a rename the saved document holds the rewritten calculated columns.
                let list = if rewrote {
                    saved
                        .doc
                        .tabs
                        .iter()
                        .find(|t| &t.key == k)
                        .map(|t| &t.objects)
                } else {
                    object_map.get(k)
                };
                list.map(|list| TabObjects {
                    tab: k.clone(),
                    objects: list.iter().map(|o| told(o, &ruled)).collect(),
                })
            })
            .collect(),
        headers,
        pivots_pending: waits,
        extract: extract.map(|x| x.cells.report),
        extracts,
        cond_formats: cond.cond_formats,
        banding: cond.banding,
        dropped,
        rebased,
    };
    Ok(([(ETAG, etag(saved.rev))], Json(body)).into_response())
}

fn sheet_op_failure(f: OpFailure) -> ApiError<SheetsHttpError> {
    domain(match f {
        OpFailure::Invalid { index, reason } => SheetsHttpError::InvalidOp { index, reason },
        OpFailure::Field {
            index,
            field,
            reason,
        } => SheetsHttpError::InvalidOpField {
            index,
            field,
            reason,
        },
        OpFailure::Input { field, reason } => {
            SheetsHttpError::Validation(ValidationError::new(field, reason))
        }
        OpFailure::Merged { index, reason } => SheetsHttpError::MergedCell { index, reason },
        OpFailure::ObjectOverlap {
            index,
            object,
            reason,
        } => SheetsHttpError::ObjectOverlap {
            index,
            object,
            reason,
        },
    })
}

/// The sheet ops of a request (T8): a document change saved like a PUT, with the inverse
/// returned and every source checked again.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_sheet_ops(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    ws_settings: &settings::SheetsSettings,
    wb: &Workbook,
    expected: i64,
    guard: &lease::WriteGuard,
    req: ApplyOpsRequest,
    tab: &str,
    together: Option<Together>,
) -> SheetsResult<Response> {
    if wb.rev != expected {
        return Err(stale_write(st, ctx, wb.id, guard, wb.rev).await);
    }
    let seqs: Vec<i64> = req
        .ops
        .iter()
        .filter_map(|op| match op {
            CellOp::TabRestore { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect();
    let restores = store::load_deleted_tabs(&st.db, wb.id, &seqs).await?;
    for seq in &seqs {
        if !restores.contains_key(seq) {
            return Err(domain(SheetsHttpError::VersionTooOld {
                current_rev: wb.rev,
            }));
        }
    }
    let mut refs: Vec<String> = Vec::new();
    for op in &req.ops {
        if let CellOp::TabInsert {
            content: Some(c), ..
        } = op
        {
            refs.push(c.clone());
        }
    }
    for list in restores.values() {
        for record in list {
            if let Some(c) = &record.tab.content {
                refs.push(c.clone());
            }
        }
    }
    let known = store::stored_content_refs(&st.db, wb.id, &refs).await?;
    let applied = crate::sheet::tab_ops::apply(&wb.doc, &req.ops, &restores, &known)
        .map_err(sheet_op_failure)?;

    crate::source::require_sql_authoring(&*st.pdp, ctx, &applied.doc, Some(&wb.doc)).await?;
    let restored: BTreeSet<&str> = req
        .ops
        .iter()
        .filter_map(|op| match op {
            CellOp::TabRestore { key, .. } => Some(key.as_str()),
            _ => None,
        })
        .collect();
    for spec in crate::source::new_table_sources(&applied.doc, Some(&wb.doc)) {
        probe_source(st, ctx, spec, false).await?;
    }
    // A restored sheet's tables are checked again for this caller, whatever the delete recorded.
    for tab in applied
        .doc
        .tabs
        .iter()
        .filter(|t| restored.contains(t.key.as_str()))
    {
        for object in &tab.objects {
            if let SheetObject::Table { source, .. } = object {
                probe_source(st, ctx, source, false).await?;
            }
        }
    }
    let relaxed = crate::doc::Limits {
        max_calc_columns: usize::MAX,
        ..ws_settings.doc_limits()
    };
    crate::doc::validate_with(&applied.doc, &relaxed)
        .map_err(|e| domain(SheetsHttpError::Validation(e)))?;
    crate::doc::check_calc_columns(&applied.doc, Some(&wb.doc), ws_settings.max_calc_columns)
        .map_err(|e| domain(SheetsHttpError::Validation(e)))?;

    let max_filled = st.sheets.limits.max_filled_cells.min(ws_settings.max_cells);
    let max_rows = ws_settings
        .max_sheet_rows
        .min(crate::sheet::content::MAX_ROWS);
    let write = together.as_ref().map(|t| log::Write {
        client: t.client,
        write_id: t.write_id,
        steps: steps_of(&req.ops, &ops::Applied::default(), &wb.doc, &applied.doc),
        inverse: applied.inverse.clone(),
        rows: 0,
        cols: 0,
    });
    let saved = store::save_tab_ops(
        &st.db,
        ctx.workspace_id,
        wb.id,
        guard,
        &applied.doc,
        expected,
        max_filled,
        max_rows,
        &applied.deleted,
        req.client,
        write.as_ref(),
    )
    .await?;
    let (dropped, rebased) = together.map_or((Vec::new(), false), |t| (t.dropped, t.rebased));
    let saved = match saved {
        UpdateOutcome::Updated(w) => w,
        UpdateOutcome::NotFound => return Err(Error::NotFound("sheet".into()).into()),
        UpdateOutcome::CoeditOff => return Err(domain(SheetsHttpError::CoeditOff)),
        UpdateOutcome::CoeditFull => return Err(domain(SheetsHttpError::CoeditFull)),
        UpdateOutcome::VersionConflict {
            current_rev,
            applied,
        } => {
            return Err(domain(SheetsHttpError::VersionConflict {
                current_rev,
                applied,
            }))
        }
        UpdateOutcome::Locked(row) => return Err(lease_refused(st, ctx, wb.id, row, false).await),
        UpdateOutcome::Lost(row) => return Err(lease_refused(st, ctx, wb.id, row, true).await),
        UpdateOutcome::SheetTooLarge { limit, would } => {
            return Err(domain(SheetsHttpError::SheetTooLarge { limit, would }))
        }
        UpdateOutcome::Invalid(e) => return Err(domain(SheetsHttpError::Validation(e))),
        UpdateOutcome::ObjectOverlap { index, message } => {
            return Err(domain(SheetsHttpError::ObjectOverlap {
                index,
                object: None,
                reason: message,
            }))
        }
    };
    let mut inverse = applied.inverse;
    for op in &mut inverse {
        if let CellOp::TabRestore { seq, .. } = op {
            if *seq == 0 {
                *seq = saved.rev;
            }
        }
    }
    audit::emit(
        &st.audit,
        ctx,
        audit::UPDATE,
        saved.id,
        saved.version,
        json!({ "tab": tab, "ops": req.ops.len(), "cells_touched": 0 }),
    );
    let body = ApplyOpsResponse {
        rev: saved.rev,
        version: saved.version,
        changed: Vec::new(),
        styles: Vec::new(),
        inverse,
        rows: 0,
        cols: 0,
        reload: true,
        merges: Vec::new(),
        objects: Vec::new(),
        cond_formats: Vec::new(),
        banding: Vec::new(),
        headers: Vec::new(),
        pivots_pending: false,
        extract: None,
        extracts: Vec::new(),
        dropped,
        rebased,
    };
    Ok(([(ETAG, etag(saved.rev))], Json(body)).into_response())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells/read",
    summary = "Read computed cells of a sheet tab by range",
    description = "Cells in the range that hold an input or a style, computed for the viewer. At most 100,000 cells per range.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = ReadCellsRequest,
    responses(
        (status = 200, description = "Cells in the range, computed for the viewer; with `layout`, also `rev` and the sheet's layout", body = ReadCellsResponse),
        (status = 400, description = "Invalid range (`invalid_input`), a data tab (`invalid_input`) or an invalid session (`invalid_session`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook; `session_forbidden` (the session belongs to another user)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); calculation took too long (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn read_cells(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<ReadCellsResponse>> {
    let wb = readable_workbook(&st, &ctx, id).await?;
    let raw = read_json(body)?;
    let req: ReadCellsRequest = serde_path_to_error::deserialize(raw).map_err(|e| {
        let path = e.path().to_string();
        let field = if path == "." {
            "body".to_string()
        } else {
            path
        };
        ValidationError::new(field, e.inner().to_string())
    })?;
    // A read that met a workbook which moved on runs once more on the fresh row.
    match read_cells_on(&st, &ctx, &wb, &tab, &req).await {
        Err(e) if moved_on(&e) => {
            let wb = readable_workbook(&st, &ctx, id).await?;
            read_cells_on(&st, &ctx, &wb, &tab, &req).await
        }
        done => done,
    }
}

/// Digest of the workbook's data sources: a model whose tables changed is never advanced.
fn tables_sig(doc: &crate::dto::WorkbookDoc) -> String {
    let sources = crate::doc::data_sources(doc);
    let bytes = serde_json::to_vec(&sources).unwrap_or_default();
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What the read job starts from: the cached model of this rev, an older model to advance, or
/// a new model built from the stored grids.
enum ReadPrep {
    Advance(
        Box<SheetModel>,
        Vec<(String, String, Arc<Grid>)>,
        Option<crate::sheet::lift::LiftEnv>,
    ),
    Fresh(
        Vec<(String, String, Grid)>,
        Option<crate::sheet::lift::LiftEnv>,
    ),
}

fn unwrap_grid(grid: Arc<Grid>) -> Grid {
    match Arc::try_unwrap(grid) {
        Ok(g) => g,
        Err(g) => (*g).clone(),
    }
}

/// The model run of `cells/read` where people edit together: one reader of the workbook queues
/// before the workbook's calculation permit ([`EvalGate::acquire_reader`]); a cached model of an
/// older rev of the same viewer is advanced to this rev instead of building a new one. A sheet
/// added, removed or renamed or a changed table builds a new model.
#[allow(clippy::too_many_arguments)]
async fn with_read_model<T, F>(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    key: &CacheKey,
    pins: &BTreeMap<String, i64>,
    session_issued_at: Option<chrono::DateTime<chrono::Utc>>,
    pivots: PreparedPivots,
    sources: String,
    job: F,
) -> SheetsResult<T>
where
    T: Send + 'static,
    F: FnOnce(SheetModel, Placed) -> Result<T, String> + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + st.sheets.limits.eval_timeout;
    let permits = st
        .sheets
        .gate
        .acquire_reader(ctx.workspace_id.0, wb.id, deadline)
        .await
        .map_err(gate_error)?;
    let cache = st.sheets.cache.clone();
    let cached = cache.take_keeping_older(key);
    let prep = match &cached {
        Some(_) => None,
        None => {
            let grids = load_grids(st, ctx, wb).await?;
            let next: Vec<(String, String, Arc<Grid>)> = grids
                .into_iter()
                .map(|(key, name, grid)| (key, name, Arc::new(grid)))
                .collect();
            let older = cache.take_older(key).and_then(|(_rev, model)| {
                let same_tabs = model.tabs().len() == next.len()
                    && model
                        .tabs()
                        .iter()
                        .zip(&next)
                        .all(|(t, (key, name, _))| t.key == *key && t.name == *name);
                (same_tabs && model.sources() == sources).then_some(model)
            });
            let env = crate::lift_engine::prepare(
                st,
                ctx,
                wb,
                pins,
                deadline.into_std(),
                session_issued_at,
            )
            .await?;
            Some(match older {
                Some(model) => ReadPrep::Advance(Box::new(model), next, env),
                None => {
                    let grids = next
                        .into_iter()
                        .map(|(key, name, grid)| (key, name, unwrap_grid(grid)))
                        .collect();
                    ReadPrep::Fresh(grids, env)
                }
            })
        }
    };
    let ran = EvalGate::run_blocking(permits, deadline, move || {
        let (mut model, placed) = match (cached, prep) {
            (Some(mut model), _) => {
                model.set_lift_deadline(deadline.into_std());
                (model, None)
            }
            (None, Some(ReadPrep::Advance(model, next, env))) => {
                let mut model = *model;
                model.set_lift_deadline(deadline.into_std());
                model.replace_env(env)?;
                model.put_grids(next)?;
                let placed = pivots.place(&mut model, None)?;
                (model, Some(placed))
            }
            (None, Some(ReadPrep::Fresh(grids, env))) => (SheetModel::assemble(grids, env)?, None),
            (None, None) => unreachable!("a cached model is handled above"),
        };
        let placed = match placed {
            Some(placed) => placed,
            None => pivots.place(&mut model, None)?,
        };
        let _held = cache.hold(model.approx_bytes());
        model.settle()?;
        pivots.remember(&placed);
        job(model, placed)
    })
    .await
    .map_err(gate_error)?;
    ran.map_err(internal)
}

/// The layout part of a read answer: the sheet as `open` shows it, without its cells.
fn layout_only(mut snapshot: SheetSnapshot) -> SheetSnapshot {
    snapshot.cells.clear();
    snapshot.truncated = false;
    snapshot
}

async fn read_cells_on(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    req: &ReadCellsRequest,
) -> SheetsResult<Json<ReadCellsResponse>> {
    let t = find_tab(&wb.doc, tab)?;
    let t = &*t;
    let (pins, issued_at) = check_session(st, ctx, wb, tab, req.session.as_deref())?;
    if t.kind == TabKind::Data {
        return Err(ValidationError::new("tab", DATA_TAB).into());
    }
    check_range(&req.range)?;
    let pins = crate::lift_engine::read_pins(st, ctx, wb, pins).await?;
    let key = CacheKey::new(
        wb.id,
        wb.rev,
        ctx.principal.user_id.0,
        req.session.as_deref(),
        &pins,
    );
    let range = req.range;
    let tab_key = tab.to_string();
    let want = Want::new(tab, Wait::UpTo(pivot_engine::EDIT_WAIT));
    let pivots = pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await?;
    let sources = tables_sig(&wb.doc);
    let layout_wanted = req.layout;
    let job_sources = sources.clone();
    let job = move |mut m: SheetModel, _: Placed| {
        let cells = m.read(&tab_key, range);
        let layout = layout_wanted.then(|| m.snapshot(&tab_key, 0)).flatten();
        m.set_sources(job_sources);
        Ok((m, cells, layout))
    };
    let together = crate::coedit::mode_of(st, ctx.workspace_id).await? == EditMode::Coedit;
    let (model, cells, layout) = if together {
        st.sheets.cache.keep_older(wb.id);
        with_read_model(st, ctx, wb, &key, &pins, issued_at, pivots, sources, job).await?
    } else {
        with_model(st, ctx, wb, &key, &pins, issued_at, pivots, job).await?
    };
    st.sheets.cache.put(key, model);
    let cells = cells.ok_or_else(|| internal("read tab is not in the model"))?;
    let layout = match (layout_wanted, layout) {
        (true, Some(snapshot)) => Some(layout_only(snapshot)),
        (true, None) => return Err(internal("read tab is not in the model")),
        (false, _) => None,
    };
    Ok(Json(ReadCellsResponse {
        cells,
        rev: layout_wanted.then_some(wb.rev),
        layout,
    }))
}

/// `pivots/run`: the pivots the sheet needs, asked as the requester, then the whole sheet again.
pub(crate) async fn run_pivots_on(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    req: &PivotsRunRequest,
) -> SheetsResult<PivotsRunResponse> {
    let t = find_tab(&wb.doc, tab)?;
    let t = &*t;
    if t.kind != TabKind::Sheet {
        return Err(ValidationError::new("tab", "pivots are computed for a sheet tab").into());
    }
    let (held, issued_at) = check_session(st, ctx, wb, tab, Some(&req.session))?;
    for (i, id) in req.pivots.iter().enumerate() {
        let is_pivot = |o: &SheetObject| matches!(o, SheetObject::Pivot { .. }) && o.id() == id;
        if !t.objects.iter().any(is_pivot) {
            let field = format!("pivots[{i}]");
            return Err(ValidationError::new(field, "not a pivot on this sheet").into());
        }
    }
    let pins = crate::lift_engine::read_pins(st, ctx, wb, held).await?;
    let key = CacheKey::new(
        wb.id,
        wb.rev,
        ctx.principal.user_id.0,
        Some(&req.session),
        &pins,
    );
    let want = Want {
        only: (!req.pivots.is_empty()).then_some(req.pivots.as_slice()),
        ..Want::new(tab, Wait::Full)
    };
    let pivots = pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await?;
    let tab_key = tab.to_string();
    let of_pivots = pivots.clone();
    let (model, sheet, placed, waits) = with_model(
        st,
        ctx,
        wb,
        &key,
        &pins,
        issued_at,
        pivots,
        move |m, placed| {
            let snap = m.snapshot(&tab_key, SNAPSHOT_MAX_CELLS);
            let waits = of_pivots.waits(&m, &placed, None, &tab_key);
            Ok((m, snap, placed, waits))
        },
    )
    .await?;
    st.sheets.cache.put(key, model);
    let sheet = sheet.ok_or_else(|| internal("the sheet is not in the model"))?;
    let at = crate::refresh::point::open_at(st, wb.id, false).await?;
    let reads = crate::refresh::point::Reads::held(at, pins);
    let now = issued_at.unwrap_or_else(chrono::Utc::now);
    let objects = object_headers(st, ctx, wb, t, &reads, &placed, now).await;
    Ok(PivotsRunResponse {
        sheet,
        objects,
        pivots_pending: waits,
    })
}

/// The keys of a value cell, and what the sheet it stands on reads: its pins and open time.
pub(crate) type CellKeys = (
    crate::viz::layout::DrillCell,
    BTreeMap<String, i64>,
    Option<chrono::DateTime<chrono::Utc>>,
);

/// The keys behind cell `at` of pivot `id`, as `session`, one of the sheet it stands on, shows
/// it: laid out for the requester at that session's pins, from their cache or by a run.
pub(crate) async fn pivot_cell_keys(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    id: &str,
    session: &str,
    at: crate::dto::Anchor,
) -> SheetsResult<CellKeys> {
    let refuse = |m: &str| ApiError::from(ValidationError::new("at", m));
    let is_pivot = |o: &SheetObject| matches!(o, SheetObject::Pivot { .. });
    let named = |o: &SheetObject| is_pivot(o) && o.id() == id;
    let host = wb.doc.tabs.iter().find(|t| t.objects.iter().any(named));
    let host = host.ok_or_else(|| refuse("this pivot does not stand on a sheet; give cell"))?;
    let (held, issued_at) = check_session(st, ctx, wb, &host.key, Some(session))?;
    let pins = crate::lift_engine::read_pins(st, ctx, wb, held).await?;
    let viewer = ctx.principal.user_id.0;
    let key = CacheKey::new(wb.id, wb.rev, viewer, Some(session), &pins);
    // Whether it has room depends on the pivots before it, on none after it.
    let mut before = Vec::new();
    for o in host.objects.iter().filter(|o| is_pivot(o)) {
        before.push(o.id().to_string());
        if o.id() == id {
            break;
        }
    }
    let want = Want {
        only: Some(&before),
        ..Want::new(&host.key, Wait::Full)
    };
    let pivots = pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await?;
    let (of_pivots, tab, pivot) = (pivots.clone(), host.key.clone(), id.to_string());
    let job = move |m: SheetModel, placed: Placed| {
        let keys = of_pivots.cell_keys(&m, &placed, &tab, &pivot, at);
        Ok((m, keys))
    };
    let (model, keys) = with_model(st, ctx, wb, &key, &pins, issued_at, pivots, job).await?;
    st.sheets.cache.put(key, model);
    let keys = keys.map_err(|e| match e {
        NoKeys::Gone => internal("the pivot is not in the model"),
        NoKeys::Outside => refuse("the cell is outside the pivot"),
        NoKeys::Label => refuse("a heading or a label has no rows of its own; choose a value"),
        NoKeys::NoResult(gap) => domain(SheetsHttpError::PivotUnavailable(gap)),
    })?;
    Ok((keys, pins, issued_at))
}

fn check_range(r: &CellRange) -> Result<(), ValidationError> {
    if r.r1 < r.r0 || r.c1 < r.c0 {
        return Err(ValidationError::new(
            "range",
            "range must have r0 <= r1 and c0 <= c1",
        ));
    }
    if r.r1 >= content::MAX_ROWS || r.c1 >= content::MAX_COLS {
        return Err(ValidationError::new("range", "range is outside the sheet"));
    }
    let cells = (u64::from(r.r1 - r.r0) + 1) * (u64::from(r.c1 - r.c0) + 1);
    if cells > crate::sheet::MAX_CELLS_PER_REQUEST {
        return Err(ValidationError::new(
            "range",
            format!(
                "a range can hold at most {} cells",
                crate::sheet::MAX_CELLS_PER_REQUEST
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_checked() {
        let r = |r0, c0, r1, c1| CellRange { r0, c0, r1, c1 };
        assert!(check_range(&r(0, 0, 0, 0)).is_ok());
        assert!(check_range(&r(2, 0, 1, 0)).is_err());
        assert!(check_range(&r(0, 3, 0, 2)).is_err());
        assert!(check_range(&r(0, 0, content::MAX_ROWS, 0)).is_err());
        assert!(check_range(&r(0, 0, 999, 99)).is_ok());
        assert!(check_range(&r(0, 0, 1000, 99)).is_err(), "100,100 cells");
    }
}
