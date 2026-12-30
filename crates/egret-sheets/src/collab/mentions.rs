//! Mentions (S5 spec 2026-12-25-r5-sheets-s5-collaboration-design.md §7.4, §9.1).
//!
//! A mention is `@[<user id>]` in the comment text plus the same id in `mentions`. The person must
//! be able to read **this** workbook: [`can_read_as`] asks the policy as that person and answers
//! `false` on every error, so a lookup that fails never lets anyone in. A person without access,
//! a deactivated one, a guest and an id nobody has all give the same `400 mention_no_access`, and
//! nothing is written (no comment, no mention row, no audit row).
//!
//! The list and the unread count hold only workbooks the caller can still read now; a trashed or
//! unreadable workbook leaves both. Neither holds any comment text.
//!
//! On a row of a connected table (B8) the people offered are those who see that row, and the list,
//! the count and the mail leave out a mention whose row the person does not see now. A mark of
//! somebody else who can read the workbook is still saved, without a word: refusing it would tell
//! the author what others see (§7.4).
//!
//! Mail is B7b (`egret-bin/src/sheets_mention_mail.rs`): it reads `comment_mentions` rows in state
//! `due` through [`due_mails`], settles each with [`mark_mail`], and calls [`prune_mentions`].

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

use chrono::{DateTime, TimeZone, Utc};
use egret_core::authz::{AuthTarget, ObjectRef, Resource, Subject};
use egret_core::http::ApiError;
use egret_core::ids::WorkspaceId;
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::for_user;
use futures_util::StreamExt;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::collab::comments::{names, person, target, viewer, RateWindow};
use crate::collab::dto::{
    CommentAnchor, Mention, MentionCandidate, MentionCandidates, MentionCandidatesRequest,
    MentionPage, MentionWorkbook, MentionsQuery,
};
use crate::collab::row_threads;
use crate::dto::ValidationError;
use crate::routes_workbook::{domain, SheetsApiState, SheetsHttpError, SheetsResult, PERM_READ};
use crate::store;

/// People shown under `@`.
const CANDIDATES: usize = 10;
/// Members looked at per round and in all while filling the list. A round costs three
/// statements (the members, their grants, the workbook's tags) however many it holds, so the
/// bound only keeps an admin with tens of thousands of members from making one key press decide
/// tens of thousands of policies.
const SCAN_BATCH: i64 = 100;
const SCAN_MAX: i64 = 1_000;
/// People whose view of a row is asked for one list, and how many at once: one engine statement
/// each. In a larger workspace the person types more of the name.
const ROW_ASK_MAX: usize = 40;
const ROW_ASK_AT_ONCE: usize = 8;
/// What of `q` is used.
const MAX_QUERY_CHARS: usize = 64;
/// Mentions per page, and rows looked at while filling a page.
const PAGE: usize = 50;
const LIST_SCAN_MAX: i64 = 1_000;
/// Comments one `read` call may name.
const MAX_READ: usize = 1_000;

fn db(e: sqlx::Error) -> ApiError<SheetsHttpError> {
    Error::Internal(e.into()).into()
}

fn invalid(field: &str, message: &str) -> ApiError<SheetsHttpError> {
    ValidationError::new(field, message).into()
}

// ---------------------------------------------------------------------------------------------
// The marker
// ---------------------------------------------------------------------------------------------

/// The ids of the `@[<uuid>]` marks of `body`, each once, in order of appearance.
pub(crate) fn marked(body: &str) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("@[") {
        rest = &rest[at + 2..];
        // A mark is exactly `@[` + 36 characters + `]`; anything else is plain text, and the
        // scan goes on right after the `@[` so a broken mark never hides the next one.
        let Some(id) = rest.get(..36).filter(|_| rest[36..].starts_with(']')) else {
            continue;
        };
        if let Ok(id) = Uuid::parse_str(id) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Can this person read this workbook
// ---------------------------------------------------------------------------------------------

/// What a read-access lookup found. `Unknown` is a lookup that failed: not a refusal and not
/// access, so a caller that must not lose work (the mention mail) tries again later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAccess {
    Yes,
    No,
    Unknown,
}

/// True only when `user` is an active member of `workspace` and the policy lets them read the
/// live workbook `workbook`. False on **every** error: a failed lookup is a refusal, never access.
/// Uses the policy's unaudited `probe`, so asking about someone else writes no denied decision.
pub async fn can_read_as(st: &SheetsApiState, workspace: Uuid, user: Uuid, workbook: Uuid) -> bool {
    read_access(st, workspace, user, workbook).await == ReadAccess::Yes
}

/// [`can_read_as`] that tells a refusal from a lookup that failed (a database or policy error).
pub async fn read_access(
    st: &SheetsApiState,
    workspace: Uuid,
    user: Uuid,
    workbook: Uuid,
) -> ReadAccess {
    let ctx = match for_user(&st.db, workspace, user).await {
        Ok(ctx) => ctx,
        Err(egret_workspace::context::ContextError::Lookup(_)) => return ReadAccess::Unknown,
        Err(_) => return ReadAccess::No,
    };
    let wb = match store::get(&st.db, WorkspaceId(workspace), workbook).await {
        Ok(Some(wb)) => wb,
        Ok(None) => return ReadAccess::No,
        Err(_) => return ReadAccess::Unknown,
    };
    if wb.deleted_at.is_some() {
        return ReadAccess::No;
    }
    let object = ObjectRef {
        kind: "sheet".into(),
        id: wb.id,
        folder_id: wb.folder_id,
        workspace_id: ctx.workspace_id,
    };
    match st
        .pdp
        .probe(
            &ctx.principal.subject(),
            PERM_READ,
            &Resource::Object(object),
        )
        .await
    {
        Ok(decision) if decision.allow => ReadAccess::Yes,
        Ok(_) => ReadAccess::No,
        Err(_) => ReadAccess::Unknown,
    }
}

async fn can_read_object(st: &SheetsApiState, ctx: &WorkspaceContext, object: ObjectRef) -> bool {
    match st
        .pdp
        .probe(
            &ctx.principal.subject(),
            PERM_READ,
            &Resource::Object(object),
        )
        .await
    {
        Ok(decision) => decision.allow,
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------------------------

/// Checks the people of a comment before anything is written; returns them (each once, the
/// author included if named). Errors with `invalid_input` when the ids of the text and of
/// `mentions` differ, and with `mention_no_access` when any of them cannot read `wb`.
pub(crate) async fn check(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &crate::dto::Workbook,
    body: &str,
    mentions: &[Uuid],
) -> SheetsResult<Vec<Uuid>> {
    let in_text = marked(body);
    let listed: HashSet<Uuid> = mentions.iter().copied().collect();
    let text: HashSet<Uuid> = in_text.iter().copied().collect();
    if listed != text {
        return Err(invalid(
            "mentions",
            "the people mentioned must be the same as the @ marks in the text",
        ));
    }
    let me = ctx.principal.user_id.0;
    for id in &in_text {
        // The author reads the workbook: they just passed the same check to be here.
        if *id != me && !can_read_as(st, ctx.workspace_id.0, *id, wb.id).await {
            return Err(domain(SheetsHttpError::MentionNoAccess));
        }
    }
    Ok(in_text)
}

/// Makes the mention rows of `comment` the people of `people` (the author never gets one):
/// rows of people no longer named go, rows of people already there stay as they are (a read
/// mention stays read), new people get a `due` row.
pub(crate) async fn sync(
    conn: &mut PgConnection,
    comment: Uuid,
    author: Uuid,
    people: &[Uuid],
) -> SheetsResult<()> {
    let wanted: Vec<Uuid> = people.iter().copied().filter(|p| *p != author).collect();
    sqlx::query("DELETE FROM sheets.comment_mentions WHERE comment_id = $1 AND user_id <> ALL($2)")
        .bind(comment)
        .bind(&wanted)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    sqlx::query(
        "INSERT INTO sheets.comment_mentions (comment_id, user_id) \
         SELECT $1, u FROM unnest($2::uuid[]) u ON CONFLICT DO NOTHING",
    )
    .bind(comment)
    .bind(&wanted)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------------------------

/// Lists of suggestions for rows of connected tables a person asked for in the last minute, in
/// all workbooks, on this replica: at most as many as comments they may write to one workbook.
static ROW_SUGGESTIONS: Mutex<Option<RateWindow>> = Mutex::new(None);

fn row_suggestions_ok(user: Uuid) -> bool {
    let mut guard = ROW_SUGGESTIONS.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .get_or_insert_with(RateWindow::default)
        .hit((user, Uuid::nil()), Instant::now())
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    id: Uuid,
    name: String,
    local: String,
    groups: Vec<Uuid>,
}

pub(crate) async fn candidates(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    q: MentionCandidatesRequest,
) -> SheetsResult<MentionCandidates> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    if !v.comment {
        return Err(domain(SheetsHttpError::CommentForbidden));
    }
    // On a row of a connected table only people who see that row are offered (B8). That asks the
    // engine once per person, under their names.
    let on_row = q.thread.is_some() || matches!(q.anchor, Some(CommentAnchor::TableRow { .. }));
    if on_row && !row_suggestions_ok(v.user) {
        return Err(Error::TooManyRequests.into());
    }
    let row = match (&q.thread, &q.anchor) {
        (Some(_), Some(_)) => {
            return Err(invalid("thread", "give a thread or an anchor, not both"))
        }
        (Some(thread), None) => {
            row_threads::require_visible(st, ctx, &wb, *thread)
                .await?
                .row
        }
        (
            None,
            Some(CommentAnchor::TableRow {
                object,
                session,
                key,
                column,
            }),
        ) => {
            Some(row_threads::settle(st, ctx, &wb, object, session, key, column.as_deref()).await?)
        }
        _ => None,
    };
    let mut asked = 0;
    let needle: String =
        q.q.as_deref()
            .unwrap_or("")
            .trim()
            .chars()
            .take(MAX_QUERY_CHARS)
            .collect();
    let me = ctx.principal.user_id.0;
    let object = ObjectRef {
        kind: "sheet".into(),
        id: wb.id,
        folder_id: wb.folder_id,
        workspace_id: ctx.workspace_id,
    };
    let mut found: Vec<MemberRow> = Vec::new();
    let mut offset = 0;
    while found.len() < CANDIDATES && offset < SCAN_MAX {
        // Active members: a live allow grant of a role in this workspace, given to them or to a
        // group of theirs. `strpos` takes `%` and `_` literally.
        let batch: Vec<MemberRow> = sqlx::query_as(concat!(
            "SELECT s.id, s.name, s.local, \
                    COALESCE((SELECT array_agg(g.group_id) FROM user_groups g WHERE g.user_id = s.id), \
                              '{}') AS groups \
               FROM ( \
               SELECT u.id, \
                      COALESCE(NULLIF(btrim(u.name), ''), split_part(u.email::text, '@', 1)) AS name, \
                      split_part(u.email::text, '@', 1) AS local \
                 FROM users u \
                WHERE u.status = 'active' \
                  AND EXISTS ( \
                      SELECT 1 FROM access_grants ag \
                       WHERE ag.scope_type = 'workspace' AND ag.scope_id = $1 AND ",
            egret_auth::live_allow_grant!("ag"),
            " AND ( (ag.principal_type = 'user' AND ag.principal_id = u.id) \
                    OR (ag.principal_type = 'group' AND ag.principal_id IN \
                          (SELECT group_id FROM user_groups WHERE user_id = u.id)) ) ) \
             ) s \
              WHERE $2 = '' OR strpos(lower(s.name), lower($2)) > 0 \
              ORDER BY lower(s.name), s.id LIMIT $3 OFFSET $4"
        ))
        .bind(ctx.workspace_id.0)
        .bind(&needle)
        .bind(SCAN_BATCH)
        .bind(offset)
        .fetch_all(&st.db.pool)
        .await
        .map_err(db)?;
        let last = (batch.len() as i64) < SCAN_BATCH;
        // The caller is always listed; everyone else only if the policy lets them read the
        // workbook, asked for the whole round at once with the unaudited probe. A failed probe
        // is a refusal for the round, never access.
        let others: Vec<&MemberRow> = batch.iter().filter(|r| r.id != me).collect();
        let subjects: Vec<Subject> = others
            .iter()
            .map(|r| Subject {
                user_id: egret_core::ids::UserId(r.id),
                group_ids: r
                    .groups
                    .iter()
                    .map(|g| egret_core::ids::GroupId(*g))
                    .collect(),
                impersonator: None,
            })
            .collect();
        let verdicts = st
            .pdp
            .probe_many(&subjects, PERM_READ, &Resource::Object(object.clone()))
            .await
            .unwrap_or_default();
        let readers: HashSet<Uuid> = others
            .iter()
            .zip(&verdicts)
            .filter(|(_, d)| d.allow)
            .map(|(r, _)| r.id)
            .collect();
        let readers: Vec<MemberRow> = batch
            .into_iter()
            .filter(|m| m.id == me || readers.contains(&m.id))
            .collect();
        match &row {
            None => found.extend(readers),
            Some((table, anchor)) => {
                // Asked as each person, a few at a time and in the list's order, up to a bound: a
                // key press must not become a query per member.
                let workspace = ctx.workspace_id.0;
                let mut sees = futures_util::stream::iter(readers)
                    .take(ROW_ASK_MAX - asked)
                    .map(|m| async move {
                        let ok = m.id == me
                            || row_threads::person_sees(st, workspace, m.id, table, anchor).await;
                        (m, ok)
                    })
                    .buffered(ROW_ASK_AT_ONCE);
                while let Some((m, ok)) = sees.next().await {
                    asked += 1;
                    if ok {
                        found.push(m);
                    }
                    if found.len() == CANDIDATES {
                        break;
                    }
                }
            }
        }
        found.truncate(CANDIDATES);
        if last || asked >= ROW_ASK_MAX {
            break;
        }
        offset += SCAN_BATCH;
    }
    let mut count: HashMap<&str, usize> = HashMap::new();
    for row in &found {
        *count.entry(row.name.as_str()).or_default() += 1;
    }
    let people = found
        .iter()
        .map(|row| MentionCandidate {
            id: row.id,
            name: row.name.clone(),
            hint: (count[row.name.as_str()] > 1).then(|| row.local.clone()),
        })
        .collect();
    Ok(MentionCandidates { people })
}

// ---------------------------------------------------------------------------------------------
// The caller's mentions
// ---------------------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct MentionRow {
    comment_id: Uuid,
    thread_id: Uuid,
    workbook_id: Uuid,
    folder_id: Option<Uuid>,
    workbook_name: String,
    author: Uuid,
    created_at: DateTime<Utc>,
    read_at: Option<DateTime<Utc>>,
}

fn cursor_of(row: &MentionRow) -> String {
    format!("{}_{}", row.created_at.timestamp_micros(), row.comment_id)
}

fn parse_cursor(raw: &str) -> SheetsResult<(DateTime<Utc>, Uuid)> {
    let bad = || invalid("cursor", "the cursor is not valid");
    let (micros, id) = raw.split_once('_').ok_or_else(bad)?;
    let micros: i64 = micros.parse().map_err(|_| bad())?;
    let at = Utc.timestamp_micros(micros).single().ok_or_else(bad)?;
    Ok((at, Uuid::parse_str(id).map_err(|_| bad())?))
}

/// Answers "can the caller read this workbook" once per workbook.
struct Readable<'a> {
    st: &'a SheetsApiState,
    ctx: &'a WorkspaceContext,
    seen: HashMap<Uuid, bool>,
}

impl Readable<'_> {
    async fn is(&mut self, workbook: Uuid, folder: Option<Uuid>) -> bool {
        if let Some(known) = self.seen.get(&workbook) {
            return *known;
        }
        let object = ObjectRef {
            kind: "sheet".into(),
            id: workbook,
            folder_id: folder,
            workspace_id: self.ctx.workspace_id,
        };
        let ok = can_read_object(self.st, self.ctx, object).await;
        self.seen.insert(workbook, ok);
        ok
    }
}

pub(crate) async fn list(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    q: MentionsQuery,
) -> SheetsResult<MentionPage> {
    let me = ctx.principal.user_id.0;
    let after = q.cursor.as_deref().map(parse_cursor).transpose()?;
    let unread_only = q.unread.unwrap_or(false);
    // A mention on a table's row the caller does not see now is in neither the list nor the count.
    let rows_seen = row_threads::visible_mentions(st, ctx).await?;
    let mut readable = Readable {
        st,
        ctx,
        seen: HashMap::new(),
    };

    let mut keep: Vec<MentionRow> = Vec::new();
    let mut after = after;
    let mut scanned = 0_i64;
    let mut more = false;
    // A page is filled from readable rows only; rows of workbooks the caller cannot read are
    // skipped, up to a bound.
    'fill: loop {
        let rows: Vec<MentionRow> = sqlx::query_as(
            "SELECT m.comment_id, c.thread_id, t.workbook_id, w.folder_id, \
                    w.name AS workbook_name, c.author, m.created_at, m.read_at \
               FROM sheets.comment_mentions m \
               JOIN sheets.comments c ON c.id = m.comment_id AND c.deleted_at IS NULL \
               JOIN sheets.comment_threads t ON t.id = c.thread_id \
               JOIN sheets.workbooks w ON w.id = t.workbook_id \
                AND w.workspace_id = $2 AND w.deleted_at IS NULL \
              WHERE m.user_id = $1 \
                AND (NOT $3 OR m.read_at IS NULL) \
                AND (t.kind <> 'table_row' OR t.id = ANY($7)) \
                AND ($4::timestamptz IS NULL OR m.created_at < $4 \
                     OR (m.created_at = $4 AND m.comment_id < $5)) \
              ORDER BY m.created_at DESC, m.comment_id DESC LIMIT $6",
        )
        .bind(me)
        .bind(ctx.workspace_id.0)
        .bind(unread_only)
        .bind(after.map(|a| a.0))
        .bind(after.map(|a| a.1).unwrap_or_else(Uuid::nil))
        .bind(PAGE as i64 + 1)
        .bind(&rows_seen)
        .fetch_all(&st.db.pool)
        .await
        .map_err(db)?;
        let exhausted = rows.len() <= PAGE;
        for row in rows {
            scanned += 1;
            after = Some((row.created_at, row.comment_id));
            if !readable.is(row.workbook_id, row.folder_id).await {
                continue;
            }
            if keep.len() == PAGE {
                more = true;
                break 'fill;
            }
            keep.push(row);
        }
        if exhausted || scanned >= LIST_SCAN_MAX {
            break;
        }
    }
    let next = more.then(|| keep.last().map(cursor_of)).flatten();

    let mut who: Vec<Uuid> = keep.iter().map(|r| r.author).collect();
    who.sort();
    who.dedup();
    let mut conn = st.db.pool.acquire().await.map_err(db)?;
    let names = names(&mut conn, ctx.workspace_id.0, who).await?;
    let mentions = keep
        .iter()
        .map(|row| Mention {
            comment: row.comment_id,
            thread: row.thread_id,
            workbook: MentionWorkbook {
                id: row.workbook_id,
                name: row.workbook_name.clone(),
            },
            author: person(&names, row.author),
            at: row.created_at,
            read: row.read_at.is_some(),
        })
        .collect();

    // The unread count is of workbooks that can be read now, like the list.
    let per_workbook: Vec<(Uuid, Option<Uuid>, i64)> = sqlx::query_as(
        "SELECT t.workbook_id, w.folder_id, count(*) \
           FROM sheets.comment_mentions m \
           JOIN sheets.comments c ON c.id = m.comment_id AND c.deleted_at IS NULL \
           JOIN sheets.comment_threads t ON t.id = c.thread_id \
           JOIN sheets.workbooks w ON w.id = t.workbook_id \
            AND w.workspace_id = $2 AND w.deleted_at IS NULL \
          WHERE m.user_id = $1 AND m.read_at IS NULL \
            AND (t.kind <> 'table_row' OR t.id = ANY($3)) \
          GROUP BY t.workbook_id, w.folder_id",
    )
    .bind(me)
    .bind(ctx.workspace_id.0)
    .bind(&rows_seen)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let mut unread = 0_u64;
    for (workbook, folder, n) in per_workbook {
        if readable.is(workbook, folder).await {
            unread += n.max(0) as u64;
        }
    }
    Ok(MentionPage {
        mentions,
        next,
        unread_count: unread,
    })
}

/// Marks the caller's own mentions of `comments` read (all when empty). Another person's
/// comment id changes nothing and says nothing.
pub(crate) async fn mark_read(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    comments: Vec<Uuid>,
) -> SheetsResult<()> {
    if comments.len() > MAX_READ {
        return Err(invalid("comments", "name at most 1,000 comments"));
    }
    // "All" is what the list shows: a mention on a table's row the caller does not see now stays
    // unread for when they see it.
    let rows_seen = if comments.is_empty() {
        row_threads::visible_mentions(st, ctx).await?
    } else {
        Vec::new()
    };
    sqlx::query(
        "UPDATE sheets.comment_mentions m SET read_at = now() \
           FROM sheets.comments c \
           JOIN sheets.comment_threads t ON t.id = c.thread_id \
           JOIN sheets.workbooks w ON w.id = t.workbook_id \
          WHERE c.id = m.comment_id AND w.workspace_id = $2 \
            AND m.user_id = $1 AND m.read_at IS NULL \
            AND (m.comment_id = ANY($3) OR (cardinality($3::uuid[]) = 0 \
                  AND (t.kind <> 'table_row' OR t.id = ANY($4))))",
    )
    .bind(ctx.principal.user_id.0)
    .bind(ctx.workspace_id.0)
    .bind(&comments)
    .bind(&rows_seen)
    .execute(&st.db.pool)
    .await
    .map_err(db)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Mail (B7b)
// ---------------------------------------------------------------------------------------------

/// A mention is mailed no sooner than this after it was written (seconds): a comment edited or a
/// mention removed within it never sends. Each failed try adds [`MAIL_BACKOFF_SECS`].
pub const MAIL_HOLD_SECS: i64 = 60;
pub const MAIL_BACKOFF_SECS: i64 = 120;
/// A mail that failed this many times is `failed` and never tried again.
pub const MAIL_MAX_TRIES: i16 = 3;
/// One mail per person and thread in this window (seconds since the last one left).
pub const MAIL_THREAD_WINDOW_SECS: i64 = 600;

/// The state of a mention's mail (`comment_mentions.mail_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailState {
    Due,
    Sent,
    Skipped,
    Failed,
}

impl MailState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Due => "due",
            Self::Sent => "sent",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// What the sender needs to decide on a due mention and write its mail. No comment text.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DueMail {
    pub comment_id: Uuid,
    pub user_id: Uuid,
    pub thread_id: Uuid,
    pub workbook_id: Uuid,
    pub workspace_id: Uuid,
    pub workspace_slug: String,
    pub workbook_name: String,
    /// The comment's author ("Former user" when the account is gone).
    pub author_name: String,
    pub created_at: DateTime<Utc>,
    pub tries: i16,
    pub read: bool,
    pub comment_gone: bool,
    pub trashed: bool,
}

/// Workspaces with a mention whose mail is `due` and whose hold ended, ordered by their oldest
/// such mention first.
pub async fn due_workspaces(conn: &mut PgConnection) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT w.workspace_id \
           FROM sheets.comment_mentions m \
           JOIN sheets.comments c ON c.id = m.comment_id \
           JOIN sheets.comment_threads t ON t.id = c.thread_id \
           JOIN sheets.workbooks w ON w.id = t.workbook_id \
          WHERE m.mail_state = 'due' \
            AND m.created_at + $1::float8 * interval '1 second' \
                + m.mail_tries::float8 * $2::float8 * interval '1 second' <= clock_timestamp() \
          GROUP BY w.workspace_id \
          ORDER BY min(m.created_at), w.workspace_id",
    )
    .bind(MAIL_HOLD_SECS as f64)
    .bind(MAIL_BACKOFF_SECS as f64)
    .fetch_all(&mut *conn)
    .await
}

/// Up to `limit` mentions whose mail is `due` and whose hold ended, oldest first, strictly after
/// `after` (`(created_at, comment, user)` of the last one looked at, so a mention left for later
/// is not met again in the same round), leaving out the workspaces in `without`, and the mentions
/// on rows of connected tables of those in `without_rows`, and only those of `workspace` when it
/// is given. The rows are locked `FOR UPDATE SKIP LOCKED` in `conn`'s transaction: two senders
/// never take the same one, and a lock holder that dies releases it.
pub async fn due_mails(
    conn: &mut PgConnection,
    after: Option<(DateTime<Utc>, Uuid, Uuid)>,
    without: &[Uuid],
    without_rows: &[Uuid],
    workspace: Option<Uuid>,
    limit: i64,
) -> Result<Vec<DueMail>, sqlx::Error> {
    let (at, comment, user) = match after {
        Some((at, c, u)) => (Some(at), c, u),
        None => (None, Uuid::nil(), Uuid::nil()),
    };
    sqlx::query_as(
        "SELECT m.comment_id, m.user_id, c.thread_id, t.workbook_id, w.workspace_id, \
                ws.slug AS workspace_slug, w.name AS workbook_name, \
                COALESCE(NULLIF(btrim(a.name), ''), split_part(a.email::text, '@', 1), \
                         'Former user') AS author_name, \
                m.created_at, m.mail_tries AS tries, m.read_at IS NOT NULL AS read, \
                c.deleted_at IS NOT NULL AS comment_gone, w.deleted_at IS NOT NULL AS trashed \
           FROM sheets.comment_mentions m \
           JOIN sheets.comments c ON c.id = m.comment_id \
           JOIN sheets.comment_threads t ON t.id = c.thread_id \
           JOIN sheets.workbooks w ON w.id = t.workbook_id \
           JOIN workspaces ws ON ws.id = w.workspace_id \
           LEFT JOIN users a ON a.id = c.author \
          WHERE m.mail_state = 'due' \
            AND m.created_at + $4::float8 * interval '1 second' \
                + m.mail_tries::float8 * $5::float8 * interval '1 second' <= clock_timestamp() \
            AND ($1::timestamptz IS NULL OR (m.created_at, m.comment_id, m.user_id) > ($1, $2, $3)) \
            AND w.workspace_id <> ALL($7) \
            AND (t.kind <> 'table_row' OR w.workspace_id <> ALL($8)) \
            AND ($9::uuid IS NULL OR w.workspace_id = $9) \
          ORDER BY m.created_at, m.comment_id, m.user_id \
          LIMIT $6 \
            FOR UPDATE OF m SKIP LOCKED",
    )
    .bind(at)
    .bind(comment)
    .bind(user)
    .bind(MAIL_HOLD_SECS as f64)
    .bind(MAIL_BACKOFF_SECS as f64)
    .bind(limit)
    .bind(without)
    .bind(without_rows)
    .bind(workspace)
    .fetch_all(&mut *conn)
    .await
}

/// Settles one mention's mail: its state and the number of tries made. Once `sent`, the time is kept
/// for the person and thread (the clock's, not the transaction's: the send ran inside it), apart
/// from the mention, so an edit that removes the mention does not forget the mail.
pub async fn mark_mail(
    conn: &mut PgConnection,
    mail: &DueMail,
    state: MailState,
    tries: i16,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE sheets.comment_mentions SET mail_state = $3, mail_tries = $4 \
          WHERE comment_id = $1 AND user_id = $2",
    )
    .bind(mail.comment_id)
    .bind(mail.user_id)
    .bind(state.as_str())
    .bind(tries)
    .execute(&mut *conn)
    .await?;
    if state == MailState::Sent {
        sqlx::query(
            "INSERT INTO sheets.mention_mails (thread_id, user_id, sent_at) \
             VALUES ($1, $2, clock_timestamp()) \
             ON CONFLICT (thread_id, user_id) DO UPDATE SET sent_at = EXCLUDED.sent_at",
        )
        .bind(mail.thread_id)
        .bind(mail.user_id)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Serialises the senders on one person and thread until `conn`'s transaction ends, so
/// [`mailed_lately`] sees the other sender's `sent`.
pub async fn lock_person_thread(
    conn: &mut PgConnection,
    thread: Uuid,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text || $2::text, 0))")
        .bind(thread)
        .bind(user)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Whether the person was mailed about this thread in the last [`MAIL_THREAD_WINDOW_SECS`]: the
/// time since that mail left, whenever the mentions were written and whether or not the mention
/// it was about still exists.
pub async fn mailed_lately(conn: &mut PgConnection, mail: &DueMail) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sheets.mention_mails \
                         WHERE thread_id = $1 AND user_id = $2 \
                           AND sent_at > clock_timestamp() - $3::float8 * interval '1 second')",
    )
    .bind(mail.thread_id)
    .bind(mail.user_id)
    .bind(MAIL_THREAD_WINDOW_SECS as f64)
    .fetch_one(&mut *conn)
    .await
}

// ---------------------------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------------------------

/// Retention (§7.5): a mention read for 90 days, or any mention 180 days old, is deleted. The
/// periodic task that sends mention mail (B7b) calls this. Returns the mentions deleted. Mail times
/// a day old, long past [`MAIL_THREAD_WINDOW_SECS`], go too.
pub async fn prune_mentions(db: &egret_metastore::Db) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "DELETE FROM sheets.comment_mentions \
          WHERE (read_at IS NOT NULL AND read_at < now() - interval '90 days') \
             OR created_at < now() - interval '180 days'",
    )
    .execute(&db.pool)
    .await?;
    sqlx::query("DELETE FROM sheets.mention_mails WHERE sent_at < now() - interval '1 day'")
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_found_once_each_in_order() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let body = format!("hi @[{a}] and @[{b}], again @[{a}]");
        assert_eq!(marked(&body), vec![a, b]);
    }

    #[test]
    fn things_that_are_not_marks_are_ignored() {
        let a = Uuid::new_v4();
        assert!(marked("").is_empty());
        assert!(marked("@[not-a-uuid] @[ ] @[").is_empty());
        assert!(marked(&format!("@{a} [{a}] @ [{a}]")).is_empty());
        assert!(marked("ạ@[ạ]😀@[").is_empty());
        // A broken mark does not hide the next one.
        assert_eq!(marked(&format!("@[x @[{a}]")), vec![a]);
        assert_eq!(marked(&format!("@[x]@[{a}]")), vec![a]);
    }
}
