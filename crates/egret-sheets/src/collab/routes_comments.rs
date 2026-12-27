//! S5 comment, row key and mention routes (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §7, §9.1).
//!
//! B5 built the comment routes (list, create, read, reply, edit, delete, resolve), B7a the mention
//! routes, B8 the row keys and the threads on rows of a connected table.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::collab::dto::{
    Comment, CommentPage, CommentText, CommentThread, CommentsQuery, CreateThread,
    MarkMentionsRead, MentionCandidates, MentionCandidatesQuery, MentionCandidatesRequest,
    MentionPage, MentionsQuery, RowCommentsQuery, RowKey, ThreadResolved,
};
use crate::collab::{comments, mentions, row_threads};
use crate::routes_workbook::{parse_body, SheetsApiState, SheetsResult};
use crate::settings::SheetsSettings;

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments",
    summary = "List comment threads",
    description = "Threads on cells and rows of sheet tabs, newest activity first; `table_row` threads are not listed. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        CommentsQuery,
    ),
    responses(
        (status = 200, description = "A page of threads", body = CommentPage),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_comments(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Query(query): Query<CommentsQuery>,
) -> SheetsResult<Json<CommentPage>> {
    Ok(Json(comments::list(&st, &ctx, id, query).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments",
    summary = "Start a comment thread",
    description = "Needs `sheet:comment`. Mentioned people must be able to open the workbook.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = CreateThread,
    responses(
        (status = 201, description = "The new thread", body = CommentThread),
        (status = 400, description = "`invalid_input`; `invalid_session`; `mention_no_access`: someone you mentioned cannot open this workbook", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`comment_forbidden`: you cannot comment in this workbook; `source_forbidden`; `session_forbidden`", body = ErrorBody),
        (status = 404, description = "`row_not_found`: this row was not found; no such workbook", body = ErrorBody),
        (status = 409, description = "`place_moved` (`details.layout_rev`): the sheet changed while you were writing; `comment_limit` (`details.limit`); `row_key_missing`: choose the row key of this table first; `row_key_not_unique`: several rows have this key", body = ErrorBody),
        (status = 410, description = "`session_expired`: open the table again", body = ErrorBody),
        (status = 429, description = "`comment_rate`: too many comments in a short time", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn create_comment_thread(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<CommentThread>)> {
    let req: CreateThread = parse_body(body)?;
    let (status, thread) = comments::create(&st, &ctx, id, req).await?;
    Ok((status, Json(thread)))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}",
    summary = "Read a comment thread",
    description = "Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("thread" = Uuid, Path, description = "Thread id"),
    ),
    responses(
        (status = 200, description = "The thread", body = CommentThread),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "`comment_gone`: deleted, or you cannot see its row; no such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_comment_thread(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, thread)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<Json<CommentThread>> {
    Ok(Json(comments::get(&st, &ctx, id, thread).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/replies",
    summary = "Reply to a thread",
    description = "Needs `sheet:comment`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("thread" = Uuid, Path, description = "Thread id"),
    ),
    request_body = CommentText,
    responses(
        (status = 201, description = "The new comment", body = Comment),
        (status = 400, description = "`invalid_input`; `mention_no_access`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`comment_forbidden`", body = ErrorBody),
        (status = 404, description = "`comment_gone`; no such workbook", body = ErrorBody),
        (status = 409, description = "`comment_limit` (`details.limit`): this thread is full", body = ErrorBody),
        (status = 429, description = "`comment_rate`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn reply_comment(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, thread)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<Comment>)> {
    let req: CommentText = parse_body(body)?;
    let (status, comment) = comments::reply(&st, &ctx, id, thread, req).await?;
    Ok((status, Json(comment)))
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/replies/{comment}",
    summary = "Edit a comment",
    description = "Only its author may edit it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("thread" = Uuid, Path, description = "Thread id"),
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    request_body = CommentText,
    responses(
        (status = 200, description = "The comment", body = Comment),
        (status = 400, description = "`invalid_input`; `mention_no_access`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the author", body = ErrorBody),
        (status = 404, description = "`comment_gone`; no such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn edit_comment(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, thread, comment)): Path<(String, Uuid, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<Comment>> {
    let req: CommentText = parse_body(body)?;
    Ok(Json(
        comments::edit(&st, &ctx, id, thread, comment, req).await?,
    ))
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/replies/{comment}",
    summary = "Delete a comment",
    description = "Its author, the owner or `sheet:manage`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("thread" = Uuid, Path, description = "Thread id"),
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the author, owner or a manager", body = ErrorBody),
        (status = 404, description = "`comment_gone`; no such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_comment(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, thread, comment)): Path<(String, Uuid, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    comments::delete(&st, &ctx, id, thread, comment).await
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/resolved",
    summary = "Resolve or reopen a thread",
    description = "The author of the thread, anyone who may edit the workbook, and the person who created the workbook can resolve or reopen a thread.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("thread" = Uuid, Path, description = "Thread id"),
    ),
    request_body = ThreadResolved,
    responses(
        (status = 200, description = "The thread", body = CommentThread),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`comment_forbidden`", body = ErrorBody),
        (status = 404, description = "`comment_gone`; no such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn resolve_comment_thread(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, thread)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<CommentThread>> {
    let req: ThreadResolved = parse_body(body)?;
    Ok(Json(
        comments::set_resolved(&st, &ctx, id, thread, req.resolved).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/rows",
    summary = "Comment threads on rows of a connected table",
    description = "Threads of one connected table, open and resolved, newest activity first. A thread on a row the caller cannot see is left out and never counted: not in `open_count`, not by `next`. `unavailable`: the rows could not be looked up now; it says nothing of whether there are threads. `anchor.key` finds the row among loaded rows; `anchor.row` is its place in the session's window order, null for an unsorted and unfiltered table and when it is not known. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        RowCommentsQuery,
    ),
    responses(
        (status = 200, description = "A page of `table_row` threads", body = CommentPage),
        (status = 400, description = "`invalid_input`; `invalid_session`; `unsupported_engine`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`source_forbidden`; `session_forbidden`", body = ErrorBody),
        (status = 404, description = "No such workbook or table, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`row_key_missing`: the table has no row key", body = ErrorBody),
        (status = 410, description = "`session_expired`: open the table again", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_row_comments(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<SheetsSettings>,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Query(query): Query<RowCommentsQuery>,
) -> SheetsResult<Json<CommentPage>> {
    let page = row_threads::list(&st, &ctx, id, query, limits.max_calc_columns).await?;
    Ok(Json(page))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/tables/{object}/row-key",
    summary = "Row key of a connected table",
    description = "The columns that name one row, for comments on rows. `columns` empty: not chosen. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("object" = String, Path, description = "The connected table: its data tab key or object id"),
    ),
    responses(
        (status = 200, description = "The row key", body = RowKey),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook or table, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_row_key(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, object)): Path<(String, Uuid, String)>,
) -> SheetsResult<Json<RowKey>> {
    Ok(Json(row_threads::get_key(&st, &ctx, id, &object).await?))
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/tables/{object}/row-key",
    summary = "Choose the row key of a connected table",
    description = "1 to 4 integer, text, date or uuid columns that name one row of the whole table. Comments made before keep the key they were made with. Needs write.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("object" = String, Path, description = "The connected table: its data tab key or object id"),
    ),
    request_body = RowKey,
    responses(
        (status = 200, description = "The row key", body = RowKey),
        (status = 400, description = "`invalid_input`: 1 to 4 columns, unknown column, a type that cannot be a key, a column you see masked or for which Egret cannot tell; `unsupported_engine`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook; `source_forbidden`", body = ErrorBody),
        (status = 404, description = "No such workbook or table, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`row_key_not_unique`: several rows have the same key", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn put_row_key(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, object)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<RowKey>> {
    let req: RowKey = parse_body(body)?;
    Ok(Json(
        row_threads::put_key(&st, &ctx, id, &object, req).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/mention-candidates",
    summary = "People who can be mentioned",
    description = "People who can open this workbook, matching `q`. Needs `sheet:comment`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        MentionCandidatesQuery,
    ),
    responses(
        (status = 200, description = "Matching people", body = MentionCandidates),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`comment_forbidden`", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_mention_candidates(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Query(query): Query<MentionCandidatesQuery>,
) -> SheetsResult<Json<MentionCandidates>> {
    let req = MentionCandidatesRequest {
        q: query.q,
        ..Default::default()
    };
    Ok(Json(mentions::candidates(&st, &ctx, id, req).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/mention-candidates",
    summary = "People who can be mentioned on a row",
    description = "As the GET, for a comment on a row of a connected table: only people who see that row. Give the `anchor` of a new comment or the `thread` of a reply; without either, or on a sheet tab, the answer is the GET's. At most 40 people are asked about per call, in name order. Reads only; a body, because key values must not be in a URL. Needs `sheet:comment`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = MentionCandidatesRequest,
    responses(
        (status = 200, description = "Matching people", body = MentionCandidates),
        (status = 400, description = "`invalid_input`; `invalid_session`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`comment_forbidden`; `source_forbidden`; `session_forbidden`", body = ErrorBody),
        (status = 404, description = "`row_not_found`; `comment_gone`; no such workbook", body = ErrorBody),
        (status = 409, description = "`row_key_missing`; `row_key_not_unique`", body = ErrorBody),
        (status = 410, description = "`session_expired`", body = ErrorBody),
        (status = 429, description = "Too many of these calls in a short time: 30 per minute and person", body = ErrorBody),
        (status = 500, description = "Internal error, or the table could not be read", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_row_mention_candidates(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<MentionCandidates>> {
    let req: MentionCandidatesRequest = parse_body(body)?;
    Ok(Json(mentions::candidates(&st, &ctx, id, req).await?))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/mentions",
    summary = "My mentions",
    description = "The caller's own mentions, in workbooks they can still read. Signed in is enough.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        MentionsQuery,
    ),
    responses(
        (status = 200, description = "A page of mentions", body = MentionPage),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_mentions(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path(_workspace): Path<String>,
    Query(query): Query<MentionsQuery>,
) -> SheetsResult<Json<MentionPage>> {
    Ok(Json(mentions::list(&st, &ctx, query).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/mentions/read",
    summary = "Mark mentions read",
    description = "These comments' mentions of the caller, or all when `comments` is empty. All leaves out mentions on rows of connected tables that the caller does not see now, or that could not be checked in time: they stay unread.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
    ),
    request_body = MarkMentionsRead,
    responses(
        (status = 204, description = "Marked"),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn mark_mentions_read(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path(_workspace): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<StatusCode> {
    let req: MarkMentionsRead = parse_body(body)?;
    mentions::mark_read(&st, &ctx, req.comments).await?;
    Ok(StatusCode::NO_CONTENT)
}
