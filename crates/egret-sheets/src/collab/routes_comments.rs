//! S5 comment, row key and mention routes (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §7, §9.1).
//!
//! B1 froze the contract: every handler answers `501 not_implemented`. B5 builds comments,
//! B7a mentions, B8 row keys and row threads.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::collab::dto::{
    Comment, CommentPage, CommentText, CommentThread, CommentsQuery, CreateThread,
    MarkMentionsRead, MentionCandidates, MentionCandidatesQuery, MentionPage, MentionsQuery,
    RowCommentsQuery, RowKey, ThreadResolved,
};
use crate::routes_workbook::{domain, parse_body, SheetsHttpError, SheetsResult};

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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_comments(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    Query(_query): Query<CommentsQuery>,
) -> SheetsResult<Json<CommentPage>> {
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 400, description = "`invalid_input`; `mention_no_access`: someone you mentioned cannot open this workbook", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`comment_forbidden`: you cannot comment in this workbook", body = ErrorBody),
        (status = 404, description = "`row_not_found`: this row was not found; no such workbook", body = ErrorBody),
        (status = 409, description = "`place_moved` (`details.layout_rev`): the sheet changed while you were writing; `comment_limit` (`details.limit`); `row_key_missing`: choose the row key of this table first", body = ErrorBody),
        (status = 429, description = "`comment_rate`: too many comments in a short time", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn create_comment_thread(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<CommentThread>)> {
    let _req: CreateThread = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_comment_thread(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _sub)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<Json<CommentThread>> {
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn reply_comment(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _sub)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<Comment>)> {
    let _req: CommentText = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn edit_comment(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _thread, _comment)): Path<(String, Uuid, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<Comment>> {
    let _req: CommentText = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_comment(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _thread, _comment)): Path<(String, Uuid, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/resolved",
    summary = "Resolve or reopen a thread",
    description = "Who may: S5 spec §7.3.",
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn resolve_comment_thread(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _sub)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<CommentThread>> {
    let _req: ThreadResolved = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/comments/rows",
    summary = "Comment threads on rows of a connected table",
    description = "Threads of one connected table, each with `row` in this session's window order if known. Rows the caller cannot see are left out. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        RowCommentsQuery,
    ),
    responses(
        (status = 200, description = "A page of `table_row` threads", body = CommentPage),
        (status = 400, description = "`invalid_input`; `invalid_session`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`row_key_missing`: the table has no row key", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_row_comments(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    Query(_query): Query<RowCommentsQuery>,
) -> SheetsResult<Json<CommentPage>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/tables/{object}/row-key",
    summary = "Row key of a connected table",
    description = "`columns` empty: not chosen. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("object" = String, Path, description = "The connected table (`catalog.schema.table`)"),
    ),
    responses(
        (status = 200, description = "The row key", body = RowKey),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_row_key(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _object)): Path<(String, Uuid, String)>,
) -> SheetsResult<Json<RowKey>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/tables/{object}/row-key",
    summary = "Choose the row key of a connected table",
    description = "Needs write.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("object" = String, Path, description = "The connected table (`catalog.schema.table`)"),
    ),
    request_body = RowKey,
    responses(
        (status = 200, description = "The row key", body = RowKey),
        (status = 400, description = "`invalid_input`: unknown column", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`row_key_not_unique`: several rows have the same key", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn put_row_key(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _object)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<RowKey>> {
    let _req: RowKey = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_mention_candidates(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    Query(_query): Query<MentionCandidatesQuery>,
) -> SheetsResult<Json<MentionCandidates>> {
    Err(domain(SheetsHttpError::NotImplemented))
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_mentions(
    WsContext(_ctx): WsContext,
    Path(_workspace): Path<String>,
    Query(_query): Query<MentionsQuery>,
) -> SheetsResult<Json<MentionPage>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/mentions/read",
    summary = "Mark mentions read",
    description = "These comments' mentions of the caller, or all when `comments` is empty.",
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
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn mark_mentions_read(
    WsContext(_ctx): WsContext,
    Path(_workspace): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<StatusCode> {
    let _req: MarkMentionsRead = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}
