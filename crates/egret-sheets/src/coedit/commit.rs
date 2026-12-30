//! A write of a workbook people edit together (plan "T7"). A write that reads a source reads it
//! first. Then, in order: the write lane, the head, the right to write, the retry lookup, the log
//! since the write's base, the source checks on the head, the transform, and the save, which under
//! the row lock reads the setting again, checks the rev, counts the editors, and adds the log row.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::header::ETAG;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::authz::require_object;
use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

use crate::coedit::dto::Dropped;
use crate::coedit::log;
use crate::coedit::steps::{RenameKind, Step};
use crate::coedit::transform::{self, Entry, Names, Rejected};
use crate::coedit::undo::{self, Undoer};
use crate::collab::lease::WriteGuard;
use crate::collab::routes_edit::write_guard;
use crate::dto::{
    ApplyOpsRequest, ApplyOpsResponse, CellOp, CellRange, ValidationError, Workbook, WorkbookDoc,
};
use crate::routes_cells;
use crate::routes_extract::{self, ExtractRefused, Prepared};
use crate::routes_workbook::{
    domain, etag, find_tab, if_match, resolve, SheetsHttpError, SheetsResult, PERM_WRITE,
};
use crate::settings::SheetsSettings;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::ops;
use crate::SheetsApiState;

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
    /// Steps of the log beside those of the ops.
    pub kept: Vec<Step>,
}

impl Together {
    fn who(&self) -> Undoer {
        Undoer {
            author: self.author,
            client: self.client,
        }
    }

    fn moved(&mut self, m: Moved) {
        self.dropped = m.dropped;
        self.rebased = m.moved;
        self.undoes = m.undoes;
        self.kept = m.kept;
    }
}

/// What moving a write past the log did to it.
#[derive(Default)]
struct Moved {
    dropped: Vec<Dropped>,
    moved: bool,
    undoes: Vec<i64>,
    kept: Vec<Step>,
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
    if req.ops.len() > 1 && req.ops.iter().any(CellOp::reads_source) {
        return Err(domain(SheetsHttpError::Extract(ExtractRefused::NotAlone)));
    }
    let sent = Sent { req, guard, base };
    // Read before the lane: no one waits for a warehouse.
    let read = match read_early(st, ctx, ws_settings, wb.id, tab, &sent).await {
        Ok(read) => read,
        // The same write, sent through another replica, may be stored by now.
        Err(e) => return made_before(st, ctx, wb.id, &sent).await?.ok_or(e),
    };

    let started = Instant::now();
    let mut tries = 1;
    loop {
        let lane = st.sheets.lanes.enter(wb.id).await;
        // The head before the lookup: a write that another replica stores after the lookup then
        // fails the rev check instead of being moved past itself.
        let head = head(st, ctx, wb.id).await?;
        if let Some(answer) = made_before(st, ctx, wb.id, &sent).await? {
            return Ok(answer);
        }
        match attempt(st, ctx, ws_settings, &head, tab, &sent, lane, read.clone()).await {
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

/// The workbook now, if the caller may still write it.
async fn head(st: &SheetsApiState, ctx: &WorkspaceContext, id: Uuid) -> SheetsResult<Workbook> {
    let (obj, wb) = resolve(st, ctx, id).await?;
    require_object(&*st.pdp, ctx, PERM_WRITE, obj).await?;
    if wb.deleted_at.is_some() {
        return Err(Error::NotFound("sheet".into()).into());
    }
    Ok(wb)
}

/// The answer to this write, if it is in the log.
async fn made_before(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    sent: &Sent,
) -> SheetsResult<Option<Response>> {
    let Some(write_id) = sent.guard.write_id else {
        return Ok(None);
    };
    let author = ctx.principal.user_id.0;
    Ok(match log::find_write(&st.db, id, author, write_id).await? {
        Some((rev, first)) => Some(again(st, ctx, rev, first).await),
        None => None,
    })
}

/// The rows of a write that reads a source, after the checks that need no lane. Those are made
/// again inside it, on the head of that moment.
async fn read_early(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    ws_settings: &SheetsSettings,
    id: Uuid,
    tab: &str,
    sent: &Sent,
) -> SheetsResult<Option<Prepared>> {
    if !sent.req.ops.first().is_some_and(CellOp::reads_source) {
        return Ok(None);
    }
    let head = head(st, ctx, id).await?;
    let written = match sent.guard.write_id {
        Some(write_id) => log::find_write(&st.db, id, ctx.principal.user_id.0, write_id).await?,
        None => None,
    };
    if written.is_some() {
        return Ok(None);
    }
    let tail = based(st, &head, sent).await?;
    let earlier = earlier(st, &head, sent, &tail).await?;
    let mut req = sent.req.clone();
    let mut forget = BTreeSet::new();
    let guard = &sent.guard;
    routes_cells::ready_ops(st, ctx, &head, tab, &mut req, &mut forget, head.rev, guard).await?;
    let who = Undoer {
        author: ctx.principal.user_id.0,
        client: sent.req.client.unwrap_or(ctx.principal.user_id.0),
    };
    let notes = if req.undo && req.base_rev.is_some() {
        load_notes(st, head.id, who.author).await?
    } else {
        Vec::new()
    };
    // The size of the write is not known before its read: only its first cell is checked here, and
    // the whole of it inside the lane.
    let first: Vec<CellRange> = match req.ops.first() {
        Some(CellOp::Extract { at, .. }) => vec![CellRange {
            r0: at.r,
            c0: at.c,
            r1: at.r,
            c1: at.c,
        }],
        _ => Vec::new(),
    };
    rebase(
        &mut req,
        tab,
        (tail, earlier),
        &head,
        who,
        Some(&first),
        &notes,
    )?;
    let Some(op) = req.ops.first() else {
        return Ok(None);
    };
    let target = find_tab(&head.doc, tab)?;
    routes_extract::prepare(st, ctx, &head, &target, op, guard, ws_settings)
        .await
        .map(Some)
}

/// Other people's comment threads ("notes") on cells, with their authors' shown names.
async fn load_notes(st: &SheetsApiState, wb: Uuid, me: Uuid) -> SheetsResult<Vec<undo::Note>> {
    let rows: Vec<(String, i32, i32, Uuid, Option<String>, bool)> = sqlx::query_as(
        "SELECT t.tab, t.r, t.c, t.created_by, btrim(u.name), (u.id IS NOT NULL) \
           FROM sheets.comment_threads t \
           LEFT JOIN users u ON u.id = t.created_by \
          WHERE t.workbook_id = $1 AND t.detached IS NULL \
            AND t.r IS NOT NULL AND t.c IS NOT NULL",
    )
    .bind(wb)
    .fetch_all(&st.db.pool)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    Ok(rows
        .into_iter()
        .filter_map(|(tab, r, c, by, name, present)| {
            if by == me {
                return None;
            }
            let name = if present {
                crate::collab::comments::shown_name(name.as_deref())
                    .unwrap_or(crate::collab::comments::UNNAMED_USER)
                    .to_string()
            } else {
                crate::collab::lease::FORMER_USER.to_string()
            };
            Some(undo::Note {
                tab,
                r: u32::try_from(r).ok()?,
                c: u32::try_from(c).ok()?,
                by: Some(crate::collab::dto::Person { id: by, name }),
            })
        })
        .collect())
}

/// The log between the write's base and `head`, after checking the base against it.
async fn based(st: &SheetsApiState, head: &Workbook, sent: &Sent) -> SheetsResult<Vec<Entry>> {
    if sent.base > head.rev {
        let why = "base_rev is newer than the workbook";
        return Err(ValidationError::new("base_rev", why).into());
    }
    // A page from before the upgrade is written only when nothing changed since it read.
    if sent.req.base_rev.is_none() && sent.base != head.rev {
        return Err(domain(SheetsHttpError::VersionConflict {
            current_rev: head.rev,
            applied: false,
        }));
    }
    // An undo reads the write it takes back too; that one must still be in the log.
    let undo = sent.req.undo && sent.req.base_rev.is_some();
    since(st, head, if undo { sent.base - 1 } else { sent.base }).await
}

/// The log before the write an undo takes back, when the undo has a use for it.
async fn earlier(
    st: &SheetsApiState,
    head: &Workbook,
    sent: &Sent,
    tail: &[Entry],
) -> SheetsResult<Vec<Entry>> {
    let undo = sent.req.undo && sent.req.base_rev.is_some();
    let Some(undone) = tail.first().filter(|e| undo && undo::wants_earlier(e)) else {
        return Ok(Vec::new());
    };
    let most = LONGEST_WALK - i64::try_from(tail.len()).unwrap_or(LONGEST_WALK);
    Ok(log::before(&st.db, head.id, undone.seq - 1, most.max(0)).await?)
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

#[allow(clippy::too_many_arguments)]
async fn attempt(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    ws_settings: &SheetsSettings,
    head: &Workbook,
    tab: &str,
    sent: &Sent,
    lane: OwnedMutexGuard<()>,
    read: Option<Prepared>,
) -> SheetsResult<Response> {
    let tail = based(st, head, sent).await?;
    let earlier = earlier(st, head, sent, &tail).await?;
    let Sent { req, guard, .. } = sent;
    let mut req = req.clone();
    // The log keeps the nil id for a save of the whole document, which counts nobody as editing.
    if req.client.is_some_and(|c| c.is_nil()) {
        return Err(ValidationError::new("client", "client must not be the nil UUID").into());
    }
    let mut together = Together {
        author: ctx.principal.user_id.0,
        client: req.client.unwrap_or(ctx.principal.user_id.0),
        write_id: guard.write_id.unwrap_or_else(Uuid::new_v4),
        lane,
        dropped: Vec::new(),
        rebased: false,
        undoes: Vec::new(),
        kept: Vec::new(),
    };
    let who = together.who();
    let notes = if req.undo && req.base_rev.is_some() {
        load_notes(st, head.id, who.author).await?
    } else {
        Vec::new()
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
        together.moved(rebase(
            &mut req,
            tab,
            (tail, earlier),
            head,
            who,
            None,
            &notes,
        )?);
        return routes_cells::apply_sheet_ops(
            st,
            ctx,
            ws_settings,
            head,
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
        routes_cells::ready_ops(st, ctx, head, tab, &mut req, &mut forget, head.rev, guard).await?;
    // What the read rows cover, and the block they replace.
    let covers: Option<Vec<CellRange>> = read.as_ref().map(|r| {
        let replaced = r.how.replaces.as_ref().map(|link| link.range);
        std::iter::once(r.cells.range).chain(replaced).collect()
    });
    together.moved(rebase(
        &mut req,
        tab,
        (tail, earlier),
        head,
        who,
        covers.as_deref(),
        &notes,
    )?);
    if req.ops.is_empty() {
        let (rows, cols) = routes_cells::load_grids(st, ctx, head)
            .await?
            .into_iter()
            .find(|(key, _, _)| key == tab)
            .map_or((0, 0), |(_, _, grid)| grid.extent());
        let body = unchanged(
            head.rev,
            head.version,
            rows,
            cols,
            Vec::new(),
            together.dropped,
        );
        return Ok(([(ETAG, etag(head.rev))], Json(body)).into_response());
    }
    routes_cells::write_cells(
        st,
        ctx,
        ws_settings,
        head,
        head.rev,
        guard,
        req,
        tab,
        ready,
        forget,
        None,
        Some(together),
        read,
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
/// starts with the write it takes back, and `earlier` is the log before that.
fn rebase(
    req: &mut ApplyOpsRequest,
    tab: &str,
    (tail, earlier): (Vec<Entry>, Vec<Entry>),
    head: &Workbook,
    who: Undoer,
    covers: Option<&[CellRange]>,
    notes: &[undo::Note],
) -> SheetsResult<Moved> {
    if tail.is_empty() {
        return Ok(Moved::default());
    }
    let ops = std::mem::take(&mut req.ops);
    let mut undoes = Vec::new();
    let mut kept = Vec::new();
    let done = if req.undo && req.base_rev.is_some() {
        undoes = vec![tail[0].seq];
        let names = names_at(&head.doc, &tail[1..]);
        undo::rebase_with_notes(ops.clone(), tab, tail, &earlier, &names, who, notes).map(|done| {
            kept = done.kept;
            transform::Rebased {
                ops: done.ops,
                dropped: done.dropped,
            }
        })
    } else {
        let names = names_at(&head.doc, &tail);
        match covers.filter(|_| ops.first().is_some_and(CellOp::reads_source)) {
            Some(covers) => transform::rebase_extract(ops.clone(), tab, &tail, &names, covers),
            None => transform::rebase_in(ops.clone(), tab, &tail, &names),
        }
    }
    .map_err(|r| domain(refused(r)))?;
    let moved = done.ops != ops;
    req.ops = done.ops;
    Ok(Moved {
        dropped: done.dropped,
        moved,
        undoes,
        kept,
    })
}
