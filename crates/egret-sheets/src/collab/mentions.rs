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
//! Mail is B7b: it reads `comment_mentions` rows in state `due`, and calls [`prune_mentions`].

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeZone, Utc};
use egret_core::authz::{AuthTarget, ObjectRef, Resource, Subject};
use egret_core::http::ApiError;
use egret_core::ids::WorkspaceId;
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::for_user;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::collab::comments::{names, person, target, viewer};
use crate::collab::dto::{
    Mention, MentionCandidate, MentionCandidates, MentionCandidatesQuery, MentionPage,
    MentionWorkbook, MentionsQuery,
};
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

/// True only when `user` is an active member of `workspace` and the policy lets them read the
/// live workbook `workbook`. False on **every** error: a failed lookup is a refusal, never access.
/// Uses the policy's unaudited `probe`, so asking about someone else writes no denied decision.
pub async fn can_read_as(st: &SheetsApiState, workspace: Uuid, user: Uuid, workbook: Uuid) -> bool {
    let Ok(ctx) = for_user(&st.db, workspace, user).await else {
        return false;
    };
    let Ok(Some(wb)) = store::get(&st.db, WorkspaceId(workspace), workbook).await else {
        return false;
    };
    if wb.deleted_at.is_some() {
        return false;
    }
    let object = ObjectRef {
        kind: "sheet".into(),
        id: wb.id,
        folder_id: wb.folder_id,
        workspace_id: ctx.workspace_id,
    };
    can_read_object(st, &ctx, object).await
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
    q: MentionCandidatesQuery,
) -> SheetsResult<MentionCandidates> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    if !v.comment {
        return Err(domain(SheetsHttpError::CommentForbidden));
    }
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
        for row in batch {
            if found.len() == CANDIDATES {
                break;
            }
            if row.id == me || readers.contains(&row.id) {
                found.push(row);
            }
        }
        if last {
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
          GROUP BY t.workbook_id, w.folder_id",
    )
    .bind(me)
    .bind(ctx.workspace_id.0)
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
    sqlx::query(
        "UPDATE sheets.comment_mentions m SET read_at = now() \
           FROM sheets.comments c \
           JOIN sheets.comment_threads t ON t.id = c.thread_id \
           JOIN sheets.workbooks w ON w.id = t.workbook_id \
          WHERE c.id = m.comment_id AND w.workspace_id = $2 \
            AND m.user_id = $1 AND m.read_at IS NULL \
            AND (cardinality($3::uuid[]) = 0 OR m.comment_id = ANY($3))",
    )
    .bind(ctx.principal.user_id.0)
    .bind(ctx.workspace_id.0)
    .bind(&comments)
    .execute(&st.db.pool)
    .await
    .map_err(db)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------------------------

/// Retention (§7.5): a mention read for 90 days, or any mention 180 days old, is deleted. The
/// periodic task that sends mention mail (B7b) calls this. Returns the rows deleted.
pub async fn prune_mentions(db: &egret_metastore::Db) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "DELETE FROM sheets.comment_mentions \
          WHERE (read_at IS NOT NULL AND read_at < now() - interval '90 days') \
             OR created_at < now() - interval '180 days'",
    )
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
