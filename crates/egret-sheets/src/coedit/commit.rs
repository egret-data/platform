//! A write of a workbook people edit together (plan "T7"). In order: the write lane, the retry
//! lookup, the head and the log since the write's base, the rights and source checks on the head,
//! the transform, and the save, which under the row lock reads the setting again, checks the rev,
//! counts the editors, and adds the log row.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::header::ETAG;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

use crate::coedit::dto::Dropped;
use crate::coedit::log;
use crate::coedit::steps::{RenameKind, Step};
use crate::coedit::transform::{self, Entry, Names, Rejected};
use crate::coedit::undo;
use crate::collab::lease::WriteGuard;
use crate::collab::routes_edit::write_guard;
use crate::dto::{
    ApplyOpsRequest, ApplyOpsResponse, CellOp, ValidationError, Workbook, WorkbookDoc,
};
use crate::routes_cells;
use crate::routes_extract::ExtractRefused;
use crate::routes_workbook::{domain, etag, find_tab, if_match, SheetsHttpError, SheetsResult};
use crate::settings::SheetsSettings;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::ops;
use crate::{store, SheetsApiState};

/// A write that another replica gets in front of is made again: at least `TRIES` times, and then
/// while `TRY_FOR` lasts. Two busy replicas take turns, so a count alone runs out.
const TRIES: usize = 3;
const TRY_FOR: Duration = Duration::from_secs(10);
const MOST_TRIES: usize = 100;
/// Log entries a write is moved past at most.
const LONGEST_WALK: i64 = 5_000;

/// What the save of a co-edited write needs beside what every write has.
pub(crate) struct Together {
    pub author: Uuid,
    pub client: Uuid,
    pub write_id: Uuid,
    /// Held from reading the head until the commit.
    pub lane: OwnedMutexGuard<()>,
    pub dropped: Vec<Dropped>,
    /// The sent positions moved.
    pub rebased: bool,
    /// The write this one takes back.
    pub undoes: Vec<i64>,
}

/// The parts of a request that do not change between tries.
struct Sent {
    req: ApplyOpsRequest,
    guard: WriteGuard,
    base: i64,
}

pub(crate) async fn commit(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    ws_settings: &SheetsSettings,
    wb: &Workbook,
    tab: &str,
    request: Request,
) -> SheetsResult<Response> {
    let if_match = match if_match(request.headers()) {
        Ok(rev) => Some(rev),
        Err(ApiError::Domain(SheetsHttpError::PreconditionRequired)) => None,
        Err(e) => return Err(e),
    };
    let guard = write_guard(ctx, request.headers())?;
    // The body is read before the lane is taken, so a slow one holds no one up. `_place` is
    // held to the end of the request.
    let (body, _place) = routes_cells::read_ops_body(st, ctx, None, request).await?;
    let req = ApplyOpsRequest::parse(body)?;
    let base = base_of(&req, &guard, if_match)?;
    bounded(st, &req.ops)?;
    let sent = Sent { req, guard, base };
    let author = ctx.principal.user_id.0;

    let started = Instant::now();
    let mut tries = 1;
    loop {
        let lane = st.sheets.lanes.enter(wb.id).await;
        if let Some(write_id) = sent.guard.write_id {
            if let Some((rev, first)) = log::find_write(&st.db, wb.id, author, write_id).await? {
                return Ok(again(st, ctx, rev, first).await);
            }
        }
        match attempt(st, ctx, ws_settings, wb.id, tab, &sent, lane).await {
            // A page from before the upgrade cannot be moved: its conflict is the answer.
            Err(e)
                if sent.req.base_rev.is_some()
                    && routes_cells::moved_on(&e)
                    && (tries < TRIES || started.elapsed() < TRY_FOR)
                    && tries < MOST_TRIES =>
            {
                tries += 1
            }
            done => return done,
        }
    }
}

/// The rev the ops were made on: `base_rev`, or `If-Match` for a page from before the upgrade.
fn base_of(req: &ApplyOpsRequest, guard: &WriteGuard, if_match: Option<i64>) -> SheetsResult<i64> {
    let Some(base) = req.base_rev else {
        return if_match.ok_or_else(|| domain(SheetsHttpError::PreconditionRequired));
    };
    if guard.write_id.is_none() {
        let why = "X-Egret-Sheet-Write is required with base_rev";
        return Err(ValidationError::new("X-Egret-Sheet-Write", why).into());
    }
    if if_match.is_some_and(|rev| rev != base) {
        return Err(ValidationError::new("base_rev", "base_rev and If-Match differ").into());
    }
    Ok(base)
}

/// Refuses positions and sizes no sheet has, before anything computes with them.
fn bounded(st: &SheetsApiState, list: &[CellOp]) -> SheetsResult<()> {
    fn inside(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.iter().all(|(key, v)| match (key.as_str(), v.as_u64()) {
                ("r" | "r0" | "r1" | "at" | "count", Some(n)) => n <= u64::from(MAX_ROWS),
                ("c" | "c0" | "c1", Some(n)) => n <= u64::from(MAX_COLS),
                _ => inside(v),
            }),
            Value::Array(list) => list.iter().all(inside),
            _ => true,
        }
    }
    for (index, op) in list.iter().enumerate() {
        let v = serde_json::to_value(op).map_err(|e| Error::Internal(e.into()))?;
        if !inside(&v) {
            return Err(domain(SheetsHttpError::InvalidOp {
                index,
                reason: format!("outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
            }));
        }
    }
    let covered = ops::cells_covered(list);
    let limit = st.sheets.limits.max_cells_per_request;
    if covered > limit {
        return Err(domain(SheetsHttpError::TooManyCellsTouched {
            limit,
            would: covered,
        }));
    }
    Ok(())
}

/// The answer to a write made before, from its log row: the same `rev` and `inverse`, no values.
async fn again(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    rev: i64,
    first: log::FirstAnswer,
) -> Response {
    let mut inverse = first.inverse;
    routes_cells::hide_rules_put_back(st, ctx, &mut inverse).await;
    let body = unchanged(
        rev,
        first.version,
        first.rows,
        first.cols,
        inverse,
        Vec::new(),
    );
    ([(ETAG, etag(rev))], Json(body)).into_response()
}

/// An answer that tells the writer to read the workbook again.
fn unchanged(
    rev: i64,
    version: i64,
    rows: u32,
    cols: u32,
    inverse: Vec<CellOp>,
    dropped: Vec<Dropped>,
) -> ApplyOpsResponse {
    ApplyOpsResponse {
        rev,
        version,
        changed: Vec::new(),
        styles: Vec::new(),
        inverse,
        rows,
        cols,
        reload: true,
        merges: Vec::new(),
        objects: Vec::new(),
        cond_formats: Vec::new(),
        banding: Vec::new(),
        headers: Vec::new(),
        pivots_pending: false,
        extract: None,
        extracts: Vec::new(),
        rebased: !dropped.is_empty(),
        dropped,
    }
}

/// The log between `base` and the head, or `version_too_old`.
async fn since(st: &SheetsApiState, head: &Workbook, base: i64) -> SheetsResult<Vec<Entry>> {
    if base == head.rev {
        return Ok(Vec::new());
    }
    let too_old = || {
        domain(SheetsHttpError::VersionTooOld {
            current_rev: head.rev,
        })
    };
    if head.rev - base > LONGEST_WALK {
        return Err(too_old());
    }
    log::tail(&st.db, head.id, base, head.rev)
        .await?
        .ok_or_else(too_old)
}

fn refused(r: Rejected) -> SheetsHttpError {
    match r {
        Rejected::OpRejected(why) => SheetsHttpError::OpRejected(why),
        Rejected::VersionTooOld { current_rev } => SheetsHttpError::VersionTooOld { current_rev },
        Rejected::ExtractReviewChanged { .. } => {
            SheetsHttpError::Extract(ExtractRefused::ReviewChanged)
        }
        Rejected::ExtractSourceGone { .. } => SheetsHttpError::Extract(ExtractRefused::SourceGone),
        Rejected::InvalidOp { index, reason } => SheetsHttpError::InvalidOp { index, reason },
    }
}

async fn attempt(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    ws_settings: &SheetsSettings,
    id: Uuid,
    tab: &str,
    sent: &Sent,
    lane: OwnedMutexGuard<()>,
) -> SheetsResult<Response> {
    let head = store::get(&st.db, ctx.workspace_id, id)
        .await?
        .filter(|wb| wb.deleted_at.is_none())
        .ok_or_else(|| Error::NotFound("sheet".into()))?;
    let Sent { req, guard, base } = sent;
    let base = *base;
    if base > head.rev {
        let why = "base_rev is newer than the workbook";
        return Err(ValidationError::new("base_rev", why).into());
    }
    // A page from before the upgrade is written only when nothing changed since it read.
    if req.base_rev.is_none() && base != head.rev {
        return Err(domain(SheetsHttpError::VersionConflict {
            current_rev: head.rev,
            applied: false,
        }));
    }
    // An undo reads the write it takes back too; that one must still be in the log.
    let undo = req.undo && req.base_rev.is_some();
    let tail = since(st, &head, if undo { base - 1 } else { base }).await?;
    let mut req = req.clone();
    let mut together = Together {
        author: ctx.principal.user_id.0,
        client: req.client.unwrap_or(ctx.principal.user_id.0),
        write_id: guard.write_id.unwrap_or_else(Uuid::new_v4),
        lane,
        dropped: Vec::new(),
        rebased: false,
        undoes: Vec::new(),
    };
    let sheet_ops = req.ops.iter().any(CellOp::is_sheet_op);
    if sheet_ops {
        if let Some(index) = req.ops.iter().position(|op| !op.is_sheet_op()) {
            return Err(domain(SheetsHttpError::InvalidOp {
                index,
                reason: "A sheet op must be sent alone".into(),
            }));
        }
        find_tab(&head.doc, tab)?;
        rebase(&mut req, tab, tail, &head, &mut together)?;
        return routes_cells::apply_sheet_ops(
            st,
            ctx,
            ws_settings,
            &head,
            head.rev,
            guard,
            req,
            tab,
            Some(together),
        )
        .await;
    }
    // Rights and sources are those of the head, not of what the writer saw.
    let mut forget = BTreeSet::new();
    let ready =
        routes_cells::ready_ops(st, ctx, &head, tab, &mut req, &mut forget, head.rev, guard)
            .await?;
    rebase(&mut req, tab, tail, &head, &mut together)?;
    if req.ops.is_empty() {
        let body = unchanged(head.rev, head.version, 0, 0, Vec::new(), together.dropped);
        return Ok(([(ETAG, etag(head.rev))], Json(body)).into_response());
    }
    routes_cells::write_cells(
        st,
        ctx,
        ws_settings,
        &head,
        head.rev,
        guard,
        req,
        tab,
        ready,
        forget,
        None,
        Some(together),
    )
    .await
}

/// The sheet and table names at the writer's base: those of the head, with the renames of `tail`
/// taken back. A formula sent with an old name is rewritten as the walk passes each rename.
fn names_at(doc: &WorkbookDoc, tail: &[Entry]) -> Names {
    let mut names = Names::from_doc(doc);
    for step in tail.iter().rev().flat_map(|e| e.steps.iter().rev()) {
        let Step::Renamed {
            kind,
            from,
            tab,
            object,
            ..
        } = step
        else {
            continue;
        };
        match (kind, tab, object) {
            (RenameKind::Tab, Some(key), _) => {
                names.tabs.insert(key.clone(), from.clone());
            }
            (RenameKind::Table, _, Some(id)) => {
                names.tables.insert(id.clone(), from.clone());
            }
            _ => {}
        }
    }
    names
}

/// Moves the ops past `tail`. Nothing to move past leaves every op as sent. An undo's `tail`
/// starts with the write it takes back.
fn rebase(
    req: &mut ApplyOpsRequest,
    tab: &str,
    tail: Vec<Entry>,
    head: &Workbook,
    together: &mut Together,
) -> SheetsResult<()> {
    let undo = req.undo && req.base_rev.is_some();
    if tail.is_empty() {
        return Ok(());
    }
    let ops = std::mem::take(&mut req.ops);
    let done = if undo {
        together.undoes = vec![tail[0].seq];
        let names = names_at(&head.doc, &tail[1..]);
        let who = undo::Undoer {
            author: together.author,
            client: together.client,
        };
        undo::rebase(ops.clone(), tab, tail, &names, who)
    } else {
        let names = names_at(&head.doc, &tail);
        transform::rebase_in(ops.clone(), tab, &tail, &names)
    }
    .map_err(|r| domain(refused(r)))?;
    together.rebased = done.ops != ops;
    together.dropped = done.dropped;
    req.ops = done.ops;
    Ok(())
}
