//! Comments on cells and rows (S5 spec 2026-12-25-r5-sheets-s5-collaboration-design.md §7, §8).
//!
//! Order of every comment route: the workbook is readable (else `404`, so a role with only
//! `sheet:comment` learns nothing), then the comment right (`403 comment_forbidden`), then the
//! text, then the limits and the rate. Ids of another workbook or workspace are `404`.
//!
//! Nothing here logs or audits a comment's text, a cell address or a mentioned person: the audit
//! detail holds ids of the thread and comment, the kind and a count.
//!
//! A mention is `@[<user id>]` in the text plus the same id in `mentions` (B7a, `mentions.rs`):
//! the two sets must match and every person must be able to read the workbook, else
//! `400 mention_no_access` before anything is written, the same answer for a person without
//! access as for an id nobody has.
//!
//! A thread on a row of a connected table (`table_row`, B8, `row_threads.rs`) exists only for a
//! person who sees that row: every route by thread id calls [`row_threads::require_visible`]
//! first, before a transaction is open, and `list` never holds one.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::{DateTime, TimeZone, Utc};
use egret_core::authz;
use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit;
use crate::collab::dto::{
    Comment, CommentAnchor, CommentCan, CommentKind, CommentPage, CommentResolved, CommentStatus,
    CommentText, CommentThread, CommentsQuery, CreateThread, Person, PlaceDetached, ThreadCan,
    ThreadKey, ThreadPlace,
};
use crate::collab::hub::{self, LiveKind};
use crate::collab::lease::FORMER_USER;
use crate::collab::mentions;
use crate::collab::places;
use crate::collab::row_threads::{self, RowAnchor};
use crate::dto::ValidationError;
use crate::routes_workbook::{
    domain, object_allowed, object_ref_for, owner_or_manage, readable_workbook, SheetsApiState,
    SheetsHttpError, SheetsResult, PERM_WRITE,
};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};

/// The typed right to comment. Holding it never gives read access.
const PERM_COMMENT: &str = "sheet:comment";

pub(crate) const MAX_THREADS: i64 = 1_000;
pub(crate) const MAX_COMMENTS: i64 = 100;
pub(crate) const MAX_BODY_CHARS: usize = 4_000;
pub(crate) const MAX_MENTIONS: usize = 20;
pub(crate) const PAGE: usize = 200;
const RATE_PER_MINUTE: usize = 30;
const RATE_WINDOW: Duration = Duration::from_secs(60);

pub(crate) fn db(e: sqlx::Error) -> ApiError<SheetsHttpError> {
    Error::Internal(e.into()).into()
}

pub(crate) fn invalid(field: &str, message: &str) -> ApiError<SheetsHttpError> {
    ValidationError::new(field, message).into()
}

/// Tells the hub that a comment of `workbook` changed. It runs on the writer's own transaction,
/// so Postgres delivers it only when that transaction commits: a refused or rolled-back write is
/// never heard. The payload is the workbook and the kind, no text and no name.
async fn notify_comments_changed(tx: &mut PgConnection, workbook: Uuid) -> SheetsResult<()> {
    hub::notify(tx, workbook, LiveKind::Comments).await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Rate limit: 30 writes per minute per user and workbook, per replica.
// ---------------------------------------------------------------------------------------------

type RateKey = (Uuid, Uuid);

#[derive(Default)]
pub(crate) struct RateWindow {
    hits: HashMap<RateKey, VecDeque<Instant>>,
}

impl RateWindow {
    /// Counts one write at `now`; false when the key already wrote [`RATE_PER_MINUTE`] times in
    /// the last minute.
    pub(crate) fn hit(&mut self, key: RateKey, now: Instant) -> bool {
        if self.hits.len() > 10_000 {
            self.hits.retain(|_, q| {
                q.back()
                    .is_some_and(|t| now.saturating_duration_since(*t) < RATE_WINDOW)
            });
        }
        let q = self.hits.entry(key).or_default();
        while q
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= RATE_WINDOW)
        {
            q.pop_front();
        }
        if q.len() >= RATE_PER_MINUTE {
            return false;
        }
        q.push_back(now);
        true
    }
}

static RATE: Mutex<Option<RateWindow>> = Mutex::new(None);

fn rate_ok(user: Uuid, workbook: Uuid) -> bool {
    let mut guard = RATE.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .get_or_insert_with(RateWindow::default)
        .hit((user, workbook), Instant::now())
}

// ---------------------------------------------------------------------------------------------
// Who the caller is for one workbook
// ---------------------------------------------------------------------------------------------

/// What the caller may do with comments of one workbook.
pub(crate) struct Viewer {
    pub user: Uuid,
    pub creator: bool,
    pub manage: bool,
    pub write: bool,
    pub comment: bool,
}

/// The workbook if it is live and readable, else `404` (an unreadable workbook is not revealed).
pub(crate) async fn target(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> SheetsResult<crate::dto::Workbook> {
    match readable_workbook(st, ctx, id).await {
        Err(ApiError::Auth(Error::Forbidden)) => Err(Error::NotFound("sheet".into()).into()),
        other => other,
    }
}

pub(crate) async fn viewer(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &crate::dto::Workbook,
) -> SheetsResult<Viewer> {
    let user = ctx.principal.user_id.0;
    let creator = wb.created_by == user;
    let manage = owner_or_manage(st, ctx, wb).await?;
    let write = object_allowed(st, ctx, PERM_WRITE, object_ref_for(ctx, wb)).await?;
    let typed = match authz::require(&*st.pdp, ctx, PERM_COMMENT).await {
        Ok(()) => true,
        Err(Error::Forbidden) => false,
        Err(e) => return Err(e.into()),
    };
    Ok(Viewer {
        user,
        creator,
        manage,
        write,
        comment: typed || write,
    })
}

/// §7.3: who may write comments: `sheet:comment` in the workspace, or `sheet:write` on this
/// workbook (`write`). Drives `EditState.can.comment` (S5 B6).
pub(crate) async fn may_comment(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    write: bool,
) -> egret_core::Result<bool> {
    if write {
        return Ok(true);
    }
    match authz::require(&*st.pdp, ctx, PERM_COMMENT).await {
        Ok(()) => Ok(true),
        Err(Error::Forbidden) => Ok(false),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------------------------

/// A body of 1 to 4,000 characters (not bytes) with something other than white space in it.
fn check_text(req: &CommentText) -> SheetsResult<()> {
    check_body(&req.body)?;
    check_mentions(&req.mentions)
}

/// Every id of `mentions` and every `@[id]` of the text is a person who can read `wb` (so the
/// comment names no one who could not open it), and the two sets are the same. Nothing is
/// written here; an error leaves no trace.
async fn check_people(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &crate::dto::Workbook,
    req_body: &str,
    mentions: &[Uuid],
) -> SheetsResult<Vec<Uuid>> {
    mentions::check(st, ctx, wb, req_body, mentions).await
}

fn check_body(body: &str) -> SheetsResult<()> {
    if body.trim().is_empty() {
        return Err(invalid("body", "write something"));
    }
    if body.chars().count() > MAX_BODY_CHARS {
        return Err(invalid("body", "a comment has at most 4,000 characters"));
    }
    Ok(())
}

fn check_mentions(mentions: &[Uuid]) -> SheetsResult<()> {
    if mentions.len() > MAX_MENTIONS {
        return Err(invalid("mentions", "a comment mentions at most 20 people"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct ThreadRow {
    id: Uuid,
    kind: String,
    tab: String,
    r: Option<i32>,
    c: Option<i32>,
    detached: Option<String>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    resolved_by: Option<Uuid>,
    resolved_at: Option<DateTime<Utc>>,
    last_at: DateTime<Utc>,
    row_key: Option<Value>,
}

#[derive(sqlx::FromRow)]
struct CommentRow {
    id: Uuid,
    thread_id: Uuid,
    author: Uuid,
    body: String,
    created_at: DateTime<Utc>,
    edited_at: Option<DateTime<Utc>>,
    deleted_at: Option<DateTime<Utc>>,
}

/// The wording for a live person with no usable name; never an email or a part of one.
pub(crate) const UNNAMED_USER: &str = "Unnamed user";

/// A live person's usable display name: trimmed, and blank or anything containing `@` is no name.
pub(crate) fn shown_name(name: Option<&str>) -> Option<&str> {
    let name = name?.trim();
    (!name.is_empty() && !name.contains('@')).then_some(name)
}

/// The display names of `ids` that are people of `workspace` today: a live allow
/// grant of a role in it, given to them or to a group of theirs (the test the mention
/// candidates use). Anyone else, an author who has left included, gets no entry, so [`person`]
/// shows them as a former user, the same as an id nobody has. A stored `@[id]` of a person of
/// another workspace therefore never turns into a name here.
///
/// With `email_fallback`, a person whose `users.name` is blank is named by their email's local
/// part (comments). Without it (version history; the stored presence and edits names use
/// [`shown_name`] too), a live member or a platform admin whose `users.name` is blank or contains
/// `@` is named [`UNNAMED_USER`], and everyone else who is gone or outside the workspace is left
/// out, so no email or part of one is ever returned.
pub(crate) async fn names_of(
    conn: &mut PgConnection,
    workspace: Uuid,
    ids: Vec<Uuid>,
    email_fallback: bool,
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(concat!(
        "SELECT u.id, btrim(u.name), split_part(u.email::text, '@', 1) \
           FROM users u \
          WHERE u.id = ANY($1) \
            AND ( EXISTS ( \
                SELECT 1 FROM access_grants ag \
                 WHERE ag.scope_type = 'workspace' AND ag.scope_id = $2 AND ",
        egret_auth::live_allow_grant!("ag"),
        " AND ( (ag.principal_type = 'user' AND ag.principal_id = u.id) \
                OR (ag.principal_type = 'group' AND ag.principal_id IN \
                      (SELECT group_id FROM user_groups WHERE user_id = u.id)) ) ) \
              OR ( NOT $3 AND EXISTS ( \
                SELECT 1 FROM access_grants pa \
                  JOIN roles pr ON pr.id = pa.role_id \
                 WHERE pr.scope = 'platform' AND pr.name = 'platform_admin' \
                   AND pa.scope_type = 'platform' AND ",
        egret_auth::live_allow_grant!("pa"),
        " AND ( (pa.principal_type = 'user' AND pa.principal_id = u.id) \
                    OR (pa.principal_type = 'group' AND pa.principal_id IN \
                          (SELECT group_id FROM user_groups WHERE user_id = u.id)) ) ) ) )"
    ))
    .bind(&ids)
    .bind(workspace)
    .bind(email_fallback)
    .fetch_all(conn)
    .await?;
    let mut names = HashMap::new();
    for (id, name, local) in rows {
        let shown = if email_fallback {
            match name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                Some(name) => Some(name.to_string()),
                None => local,
            }
        } else {
            Some(
                shown_name(name.as_deref())
                    .unwrap_or(UNNAMED_USER)
                    .to_string(),
            )
        };
        if let Some(shown) = shown {
            names.insert(id, shown);
        }
    }
    Ok(names)
}

pub(crate) async fn names(
    conn: &mut PgConnection,
    workspace: Uuid,
    ids: Vec<Uuid>,
) -> SheetsResult<HashMap<Uuid, String>> {
    names_of(conn, workspace, ids, true).await.map_err(db)
}

pub(crate) fn person(names: &HashMap<Uuid, String>, id: Uuid) -> Person {
    Person {
        id,
        name: names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| FORMER_USER.into()),
    }
}

fn comment_dto(row: CommentRow, names: &HashMap<Uuid, String>, v: &Viewer) -> Comment {
    let deleted = row.deleted_at.is_some();
    let mentions = mentions::marked(&row.body)
        .into_iter()
        .map(|id| person(names, id))
        .collect();
    Comment {
        id: row.id,
        author: person(names, row.author),
        body: row.body,
        mentions,
        created_at: row.created_at,
        edited_at: row.edited_at,
        deleted,
        can: CommentCan {
            edit: !deleted && row.author == v.user && v.comment,
            delete: !deleted && (row.author == v.user || v.creator || v.manage),
        },
    }
}

/// The threads `ids` of `workbook`, in the order of `ids`; ids that are gone are left out. The
/// caller has checked that the viewer may know of each one.
pub(crate) async fn load_threads(
    conn: &mut PgConnection,
    workspace: Uuid,
    workbook: Uuid,
    ids: &[Uuid],
    v: &Viewer,
) -> SheetsResult<Vec<CommentThread>> {
    let threads: Vec<ThreadRow> = sqlx::query_as(
        "SELECT id, kind, tab, r, c, detached, created_by, created_at, resolved_by, resolved_at, \
                last_at, row_key \
           FROM sheets.comment_threads WHERE workbook_id = $1 AND id = ANY($2)",
    )
    .bind(workbook)
    .bind(ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let comments: Vec<CommentRow> = sqlx::query_as(
        "SELECT id, thread_id, author, body, created_at, edited_at, deleted_at \
           FROM sheets.comments WHERE thread_id = ANY($1) ORDER BY created_at, id",
    )
    .bind(ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let mut who: Vec<Uuid> = comments.iter().map(|c| c.author).collect();
    who.extend(comments.iter().flat_map(|c| mentions::marked(&c.body)));
    who.extend(threads.iter().filter_map(|t| t.resolved_by));
    who.sort();
    who.dedup();
    let names = names(conn, workspace, who).await?;

    let mut by_thread: HashMap<Uuid, Vec<Comment>> = HashMap::new();
    for row in comments {
        let tid = row.thread_id;
        by_thread
            .entry(tid)
            .or_default()
            .push(comment_dto(row, &names, v));
    }
    let mut by_id: HashMap<Uuid, ThreadRow> = threads.into_iter().map(|t| (t.id, t)).collect();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(t) = by_id.remove(id) else { continue };
        let kind = match t.kind.as_str() {
            "cell" => CommentKind::Cell,
            "row" => CommentKind::Row,
            _ => CommentKind::TableRow,
        };
        let detached = t
            .detached
            .as_deref()
            .and_then(|d| serde_json::from_value::<PlaceDetached>(Value::String(d.into())).ok());
        let row: Option<RowAnchor> = t.row_key.and_then(|k| serde_json::from_value(k).ok());
        out.push(CommentThread {
            id: t.id,
            anchor: ThreadPlace {
                kind,
                tab: t.tab,
                r: t.r.and_then(|r| u32::try_from(r).ok()),
                c: t.c.and_then(|c| u32::try_from(c).ok()),
                column: row.as_ref().and_then(|a| a.column.clone()),
                row: None,
                detached,
                key: row.map(|a| ThreadKey {
                    columns: a.columns,
                    values: a.values,
                }),
            },
            resolved: match (t.resolved_by, t.resolved_at) {
                (Some(by), Some(at)) => Some(CommentResolved {
                    by: person(&names, by),
                    at,
                }),
                _ => None,
            },
            comments: by_thread.remove(id).unwrap_or_default(),
            can: ThreadCan {
                reply: v.comment,
                resolve: can_resolve(v, t.created_by),
            },
            created_at: t.created_at,
            last_at: t.last_at,
        });
    }
    Ok(out)
}

/// §7.3: the author of the thread, whoever has `sheet:write`, the workbook creator.
fn can_resolve(v: &Viewer, thread_author: Uuid) -> bool {
    v.user == thread_author || v.write || v.creator
}

pub(crate) fn cursor_of(t: &CommentThread) -> String {
    format!("{}_{}", t.last_at.timestamp_micros(), t.id)
}

pub(crate) fn parse_cursor(raw: &str) -> SheetsResult<(DateTime<Utc>, Uuid)> {
    let bad = || invalid("cursor", "the cursor is not valid");
    let (micros, id) = raw.split_once('_').ok_or_else(bad)?;
    let micros: i64 = micros.parse().map_err(|_| bad())?;
    let at = Utc.timestamp_micros(micros).single().ok_or_else(bad)?;
    Ok((at, Uuid::parse_str(id).map_err(|_| bad())?))
}

pub(crate) async fn list(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    q: CommentsQuery,
) -> SheetsResult<CommentPage> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    let after = q.cursor.as_deref().map(parse_cursor).transpose()?;
    let status = match q.status.unwrap_or_default() {
        CommentStatus::Open => "open",
        CommentStatus::Resolved => "resolved",
        CommentStatus::All => "all",
    };
    let mut conn = st.db.pool.acquire().await.map_err(db)?;
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND kind IN ('cell', 'row') \
            AND ($2 = 'all' OR ($2 = 'open') = (resolved_at IS NULL)) \
            AND ($3::text IS NULL OR tab = $3) \
            AND ($4::timestamptz IS NULL OR last_at < $4 OR (last_at = $4 AND id < $5)) \
          ORDER BY last_at DESC, id DESC LIMIT $6",
    )
    .bind(wb.id)
    .bind(status)
    .bind(q.tab.as_deref())
    .bind(after.map(|a| a.0))
    .bind(after.map(|a| a.1).unwrap_or_else(Uuid::nil))
    .bind(PAGE as i64 + 1)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let more = ids.len() > PAGE;
    ids.truncate(PAGE);
    let threads = load_threads(&mut conn, ctx.workspace_id.0, wb.id, &ids, &v).await?;
    let next = more.then(|| threads.last().map(cursor_of)).flatten();
    let open_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND kind IN ('cell', 'row') AND resolved_at IS NULL",
    )
    .bind(wb.id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    Ok(CommentPage {
        threads,
        next,
        open_count: open_count.max(0) as u64,
        unavailable: false,
    })
}

pub(crate) async fn get(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    thread: Uuid,
) -> SheetsResult<CommentThread> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    let on_row = row_threads::require_visible(st, ctx, &wb, thread)
        .await?
        .row
        .is_some();
    let mut conn = st.db.pool.acquire().await.map_err(db)?;
    one_thread(&mut conn, ctx.workspace_id.0, wb.id, thread, &v, on_row).await
}

/// A thread of `workbook` that the caller was found to see, else `comment_gone`. `on_row` is what
/// that check found: a thread on a table's row is never read as another kind.
async fn one_thread(
    conn: &mut PgConnection,
    workspace: Uuid,
    workbook: Uuid,
    thread: Uuid,
    v: &Viewer,
    on_row: bool,
) -> SheetsResult<CommentThread> {
    let listed: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND id = $2 AND (kind = 'table_row') = $3",
    )
    .bind(workbook)
    .bind(thread)
    .bind(on_row)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let Some(id) = listed else {
        return Err(domain(SheetsHttpError::CommentGone));
    };
    load_threads(conn, workspace, workbook, &[id], v)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| domain(SheetsHttpError::CommentGone))
}

// ---------------------------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------------------------

fn emit(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    action: &str,
    wb: &crate::dto::Workbook,
    thread: Uuid,
    comment: Option<Uuid>,
    extra: Value,
) {
    let mut detail = json!({ "thread": thread, "mentions": 0 });
    if let Some(c) = comment {
        detail["comment"] = json!(c);
    }
    if let (Value::Object(extra), Some(o)) = (extra, detail.as_object_mut()) {
        o.extend(extra);
    }
    audit::emit(&st.audit, ctx, action, wb.id, wb.version, detail);
}

/// What the stored place of a new thread is: the tab key, the row and the column.
fn place_of(
    anchor: &CommentAnchor,
    doc: &Value,
) -> SheetsResult<(&'static str, String, i32, Option<i32>)> {
    let (kind, tab, r, c) = match anchor {
        CommentAnchor::Cell { tab, r, c } => ("cell", tab, *r, Some(*c)),
        CommentAnchor::Row { tab, r } => ("row", tab, *r, None),
        // `create` settles these by their key.
        CommentAnchor::TableRow { .. } => return Err(domain(SheetsHttpError::RowKeyMissing)),
    };
    let found = doc["tabs"]
        .as_array()
        .and_then(|tabs| tabs.iter().find(|t| t["key"].as_str() == Some(tab)));
    let Some(found) = found else {
        return Err(invalid("anchor.tab", "this tab does not exist"));
    };
    if found["kind"].as_str() != Some("sheet") {
        return Err(invalid(
            "anchor.tab",
            "only sheet tabs take comments on cells",
        ));
    }
    if r >= MAX_ROWS || c.is_some_and(|c| c >= MAX_COLS) {
        return Err(invalid("anchor", "this place is outside the sheet"));
    }
    Ok((kind, tab.clone(), r as i32, c.map(|c| c as i32)))
}

pub(crate) async fn create(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    req: CreateThread,
) -> SheetsResult<(StatusCode, CommentThread)> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    if !v.comment {
        return Err(domain(SheetsHttpError::CommentForbidden));
    }
    check_body(&req.body)?;
    check_mentions(&req.mentions)?;
    let people = check_people(st, ctx, &wb, &req.body, &req.mentions).await?;
    if !rate_ok(v.user, wb.id) {
        return Err(domain(SheetsHttpError::CommentRate));
    }
    // The engine is asked before the transaction: it may take seconds.
    let on_row = match &req.anchor {
        CommentAnchor::TableRow {
            object,
            session,
            key,
            column,
        } => {
            let (_, anchor) =
                row_threads::settle(st, ctx, &wb, object, session, key, column.as_deref()).await?;
            Some((object.clone(), anchor))
        }
        _ => None,
    };

    let mut tx = st.db.pool.begin().await.map_err(db)?;
    // The share lock keeps a move of rows (which holds the row exclusively) from running between
    // the `layout_rev` check and the insert (§7.1).
    let row: Option<(i64, i64, i64, sqlx::types::Json<Value>)> = sqlx::query_as(
        "SELECT w.layout_rev, w.rev, w.version, v.doc \
           FROM sheets.workbooks w \
           JOIN sheets.workbook_versions v ON v.workbook_id = w.id AND v.version = w.version \
          WHERE w.id = $1 AND w.workspace_id = $2 AND w.deleted_at IS NULL \
            FOR SHARE OF w",
    )
    .bind(wb.id)
    .bind(ctx.workspace_id.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some((layout_rev, rev, version, doc)) = row else {
        return Err(Error::NotFound("sheet".into()).into());
    };
    // An honest client read `rev` from the workbook, so it is never ahead of it; one that is
    // would skip the moved-place check for every later move.
    if req.rev > rev {
        return Err(invalid("rev", "this revision is newer than the workbook's"));
    }
    let (kind, tab, r, c) = match &on_row {
        // Moved lines do not matter to a row's key; the table must still be the one it was read in.
        Some((object, anchor)) => {
            if places::table_ref(&doc.0, object).as_ref() != Some(&anchor.source) {
                return Err(Error::NotFound("table".into()).into());
            }
            ("table_row", object.clone(), None, None)
        }
        None => {
            if req.rev < layout_rev {
                return Err(domain(SheetsHttpError::PlaceMoved { layout_rev }));
            }
            let (kind, tab, r, c) = place_of(&req.anchor, &doc.0)?;
            // S5 B6: a merge's hidden cell goes to its top-left; a connected table's cells take
            // `table_row` threads only.
            let cell = c.map(|c| c as u32);
            match places::settle_anchor(&st.db, wb.id, &doc.0, &tab, r as u32, cell).await? {
                places::Anchored::At(r, c) => (kind, tab, Some(r as i32), c.map(|c| c as i32)),
                places::Anchored::UnderTable => {
                    return Err(invalid(
                        "anchor",
                        "a connected table covers this place; comment on its row instead",
                    ))
                }
            }
        }
    };

    // One writer counts at a time, so two creates cannot both pass the limit.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("sheets.comment_threads:{}", wb.id))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let threads: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1")
            .bind(wb.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if threads >= MAX_THREADS {
        return Err(domain(SheetsHttpError::CommentLimit {
            limit: MAX_THREADS as u64,
            thread: false,
        }));
    }

    let (thread, comment) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO sheets.comment_threads \
           (id, workbook_id, kind, tab, r, c, created_by, row_key) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(thread)
    .bind(wb.id)
    .bind(kind)
    .bind(&tab)
    .bind(r)
    .bind(c)
    .bind(v.user)
    .bind(on_row.as_ref().map(|(_, a)| sqlx::types::Json(a)))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query(
        "INSERT INTO sheets.comment_places (thread_id, from_version, tab, r, c) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(thread)
    .bind(version)
    .bind(&tab)
    .bind(r)
    .bind(c)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query(
        "INSERT INTO sheets.comments (id, thread_id, author, body) VALUES ($1, $2, $3, $4)",
    )
    .bind(comment)
    .bind(thread)
    .bind(v.user)
    .bind(&req.body)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    mentions::sync(&mut tx, comment, v.user, &people).await?;
    let out = one_thread(
        &mut tx,
        ctx.workspace_id.0,
        wb.id,
        thread,
        &v,
        on_row.is_some(),
    )
    .await?;
    notify_comments_changed(&mut tx, wb.id).await?;
    tx.commit().await.map_err(db)?;

    emit(
        st,
        ctx,
        audit::COMMENT_CREATE,
        &wb,
        thread,
        Some(comment),
        json!({ "kind": kind, "mentions": people.len() }),
    );
    Ok((StatusCode::CREATED, out))
}

pub(crate) async fn reply(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    thread: Uuid,
    req: CommentText,
) -> SheetsResult<(StatusCode, Comment)> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    if !v.comment {
        return Err(domain(SheetsHttpError::CommentForbidden));
    }
    check_text(&req)?;
    let people = check_people(st, ctx, &wb, &req.body, &req.mentions).await?;
    let on_row = row_threads::require_visible(st, ctx, &wb, thread)
        .await?
        .row
        .is_some();
    let mut tx = st.db.pool.begin().await.map_err(db)?;
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND id = $2 AND (kind = 'table_row') = $3 FOR UPDATE",
    )
    .bind(wb.id)
    .bind(thread)
    .bind(on_row)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    if locked.is_none() {
        return Err(domain(SheetsHttpError::CommentGone));
    }
    if !rate_ok(v.user, wb.id) {
        return Err(domain(SheetsHttpError::CommentRate));
    }
    // Deleted comments count: they stay in the thread as tombstones.
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.comments WHERE thread_id = $1")
            .bind(thread)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if count >= MAX_COMMENTS {
        return Err(domain(SheetsHttpError::CommentLimit {
            limit: MAX_COMMENTS as u64,
            thread: true,
        }));
    }
    let comment = Uuid::new_v4();
    let row: CommentRow = sqlx::query_as(
        "INSERT INTO sheets.comments (id, thread_id, author, body) VALUES ($1, $2, $3, $4) \
         RETURNING id, thread_id, author, body, created_at, edited_at, deleted_at",
    )
    .bind(comment)
    .bind(thread)
    .bind(v.user)
    .bind(&req.body)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE sheets.comment_threads SET last_at = clock_timestamp() WHERE id = $1")
        .bind(thread)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    mentions::sync(&mut tx, comment, v.user, &people).await?;
    let mut who = people.clone();
    who.push(v.user);
    let names = names(&mut tx, ctx.workspace_id.0, who).await?;
    notify_comments_changed(&mut tx, wb.id).await?;
    tx.commit().await.map_err(db)?;
    emit(
        st,
        ctx,
        audit::COMMENT_CREATE,
        &wb,
        thread,
        Some(comment),
        json!({ "kind": "reply", "mentions": people.len() }),
    );
    Ok((StatusCode::CREATED, comment_dto(row, &names, &v)))
}

pub(crate) async fn edit(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    thread: Uuid,
    comment: Uuid,
    req: CommentText,
) -> SheetsResult<Comment> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    // Like create and reply: an admin who stops comments stops editing too (spec S5-9).
    if !v.comment {
        return Err(domain(SheetsHttpError::CommentForbidden));
    }
    let on_row = row_threads::require_visible(st, ctx, &wb, thread)
        .await?
        .row
        .is_some();
    let mut tx = st.db.pool.begin().await.map_err(db)?;
    let author = lock_comment(&mut tx, wb.id, thread, comment, on_row).await?;
    if author != v.user {
        return Err(Error::Forbidden.into());
    }
    check_text(&req)?;
    let people = check_people(st, ctx, &wb, &req.body, &req.mentions).await?;
    let row: CommentRow = sqlx::query_as(
        "UPDATE sheets.comments SET body = $2, edited_at = clock_timestamp() WHERE id = $1 \
         RETURNING id, thread_id, author, body, created_at, edited_at, deleted_at",
    )
    .bind(comment)
    .bind(&req.body)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    mentions::sync(&mut tx, comment, v.user, &people).await?;
    let mut who = people.clone();
    who.push(v.user);
    let names = names(&mut tx, ctx.workspace_id.0, who).await?;
    notify_comments_changed(&mut tx, wb.id).await?;
    tx.commit().await.map_err(db)?;
    emit(
        st,
        ctx,
        audit::COMMENT_UPDATE,
        &wb,
        thread,
        Some(comment),
        json!({ "mentions": people.len() }),
    );
    Ok(comment_dto(row, &names, &v))
}

/// Locks the thread and returns the author of a live comment of it; anything else is
/// `comment_gone`.
async fn lock_comment(
    conn: &mut PgConnection,
    workbook: Uuid,
    thread: Uuid,
    comment: Uuid,
    on_row: bool,
) -> SheetsResult<Uuid> {
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND id = $2 AND (kind = 'table_row') = $3 FOR UPDATE",
    )
    .bind(workbook)
    .bind(thread)
    .bind(on_row)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    if locked.is_none() {
        return Err(domain(SheetsHttpError::CommentGone));
    }
    let author: Option<Uuid> = sqlx::query_scalar(
        "SELECT author FROM sheets.comments \
          WHERE id = $1 AND thread_id = $2 AND deleted_at IS NULL",
    )
    .bind(comment)
    .bind(thread)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    author.ok_or_else(|| domain(SheetsHttpError::CommentGone))
}

pub(crate) async fn delete(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    thread: Uuid,
    comment: Uuid,
) -> SheetsResult<StatusCode> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    let on_row = row_threads::require_visible(st, ctx, &wb, thread)
        .await?
        .row
        .is_some();
    let mut tx = st.db.pool.begin().await.map_err(db)?;
    let author = lock_comment(&mut tx, wb.id, thread, comment, on_row).await?;
    let own = author == v.user;
    if !(own || v.creator || v.manage) {
        return Err(Error::Forbidden.into());
    }
    // The text goes at once; the row stays as a tombstone while the thread has other comments.
    sqlx::query(
        "UPDATE sheets.comments SET body = '', deleted_at = clock_timestamp() WHERE id = $1",
    )
    .bind(comment)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("DELETE FROM sheets.comment_mentions WHERE comment_id = $1")
        .bind(comment)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.comments WHERE thread_id = $1 AND deleted_at IS NULL",
    )
    .bind(thread)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if live == 0 {
        sqlx::query("DELETE FROM sheets.comment_threads WHERE id = $1")
            .bind(thread)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    }
    notify_comments_changed(&mut tx, wb.id).await?;
    tx.commit().await.map_err(db)?;
    emit(
        st,
        ctx,
        audit::COMMENT_DELETE,
        &wb,
        thread,
        Some(comment),
        json!({ "own": own }),
    );
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn set_resolved(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    thread: Uuid,
    resolved: bool,
) -> SheetsResult<CommentThread> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    let on_row = row_threads::require_visible(st, ctx, &wb, thread)
        .await?
        .row
        .is_some();
    let mut tx = st.db.pool.begin().await.map_err(db)?;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT created_by FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND id = $2 AND (kind = 'table_row') = $3 FOR UPDATE",
    )
    .bind(wb.id)
    .bind(thread)
    .bind(on_row)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some(owner) = owner else {
        return Err(domain(SheetsHttpError::CommentGone));
    };
    if !can_resolve(&v, owner) {
        return Err(domain(SheetsHttpError::CommentForbidden));
    }
    sqlx::query(
        "UPDATE sheets.comment_threads \
            SET resolved_by = CASE WHEN $2 THEN $3 END, \
                resolved_at = CASE WHEN $2 THEN clock_timestamp() END \
          WHERE id = $1",
    )
    .bind(thread)
    .bind(resolved)
    .bind(v.user)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    let out = one_thread(&mut tx, ctx.workspace_id.0, wb.id, thread, &v, on_row).await?;
    notify_comments_changed(&mut tx, wb.id).await?;
    tx.commit().await.map_err(db)?;
    let action = if resolved {
        audit::COMMENT_RESOLVE
    } else {
        audit::COMMENT_REOPEN
    };
    emit(st, ctx, action, &wb, thread, None, json!({}));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_window_lets_30_through_and_stops_the_31st_until_a_minute_passed() {
        let mut w = RateWindow::default();
        let key = (Uuid::new_v4(), Uuid::new_v4());
        let t0 = Instant::now();
        for i in 0..30 {
            assert!(w.hit(key, t0), "write {i}");
        }
        assert!(!w.hit(key, t0), "the 31st in the same minute");
        assert!(!w.hit(key, t0 + Duration::from_secs(59)));
        assert!(w.hit(key, t0 + Duration::from_secs(60)), "a minute later");
        // Another user or workbook has its own count.
        assert!(w.hit((Uuid::new_v4(), key.1), t0));
    }

    #[test]
    fn a_body_counts_characters_not_bytes() {
        let viet = "ạ".repeat(MAX_BODY_CHARS);
        assert!(viet.len() > MAX_BODY_CHARS, "multi-byte text");
        assert!(check_body(&viet).is_ok());
        assert!(check_body(&format!("{viet}ạ")).is_err());
        let emoji = "😀".repeat(MAX_BODY_CHARS);
        assert!(check_body(&emoji).is_ok());
        assert!(check_body("   \n").is_err());
    }

    #[test]
    fn a_cursor_round_trips_and_garbage_is_refused() {
        let id = Uuid::new_v4();
        let at = Utc.timestamp_micros(1_700_000_000_123_456).unwrap();
        let (a, b) = parse_cursor(&format!("{}_{id}", at.timestamp_micros())).unwrap();
        assert_eq!((a, b), (at, id));
        assert!(parse_cursor("nope").is_err());
        assert!(parse_cursor("12_notauuid").is_err());
    }
}
