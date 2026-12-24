//! S5 edit lease routes (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §4, §9.1).
//!
//! B1 froze the contract: every handler answers `501 not_implemented`. B2 builds start,
//! renew and release; B3 take over, requests and move here. Lease logic stays here and in
//! `lease.rs` (§12).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::collab::dto::{
    EditAnswer, EditClient, EditGrant, EditHold, EditQuery, EditRequest, EditState,
};
use crate::routes_workbook::{domain, parse_body, SheetsHttpError, SheetsResult};

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit",
    summary = "Who is editing",
    description = "The lease as the caller sees it. Needs read. `lease_id` is never in it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        EditQuery,
    ),
    responses(
        (status = 200, description = "The lease and document counters for this receiver", body = EditState),
        (status = 400, description = "`invalid_input`: `client` is missing or not a UUID", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_edit(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    Query(_query): Query<EditQuery>,
) -> SheetsResult<Json<EditState>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/start",
    summary = "Start editing",
    description = "Takes the lease for this tab when it is free, expired, or handed to the caller. Needs write.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = EditClient,
    responses(
        (status = 200, description = "Control: the lease id goes only to this tab", body = EditGrant),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`edit_locked`: someone else is editing, or you are in another tab; `details.state` is the `EditState`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn start_edit(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditGrant>> {
    let _req: EditClient = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/renew",
    summary = "Keep control",
    description = "Renews the lease of this tab. Needs write.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = EditHold,
    responses(
        (status = 200, description = "The lease as the holder sees it", body = EditState),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`edit_lost`: this tab no longer holds the lease; `details.state` is the `EditState`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn renew_edit(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let _req: EditHold = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/release",
    summary = "Stop editing",
    description = "Ends the lease of this tab. Signed in is enough; `204` also when the lease is already gone.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = EditHold,
    responses(
        (status = 204, description = "Released, or already gone"),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn release_edit(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<StatusCode> {
    let _req: EditHold = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/take-over",
    summary = "Take over editing",
    description = "Moves control to the caller after the grace time. Needs write and owner or `sheet:manage`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = EditClient,
    responses(
        (status = 200, description = "The lease with `handover` set", body = EditState),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`take_over_forbidden`: only the workbook owner or an admin can take over; no write access", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn take_over_edit(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let _req: EditClient = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/move-here",
    summary = "Edit in this tab",
    description = "Moves the caller's own lease to this tab. Needs write; the holder must be the caller.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = EditClient,
    responses(
        (status = 200, description = "The lease with `handover` set", body = EditState),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`edit_locked`: someone else holds the lease; `details.state` is the `EditState`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn move_edit_here(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let _req: EditClient = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/requests",
    summary = "Ask to edit",
    description = "Asks the holder for control. Needs write.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = EditClient,
    responses(
        (status = 201, description = "The open request", body = EditRequest),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 409, description = "`too_many_requests`: too many people are asking to edit", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn create_edit_request(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<EditRequest>)> {
    let _req: EditClient = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/requests/{request}",
    summary = "Withdraw a request to edit",
    description = "Only the asker may withdraw it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("request" = Uuid, Path, description = "Request id"),
    ),
    responses(
        (status = 204, description = "Withdrawn"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook or request of yours", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_edit_request(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _sub)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/edit/requests/{request}/answer",
    summary = "Answer a request to edit",
    description = "The holder gives control to the asker or declines.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("request" = Uuid, Path, description = "Request id"),
    ),
    request_body = EditAnswer,
    responses(
        (status = 200, description = "The lease after the answer", body = EditState),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the holder of the lease", body = ErrorBody),
        (status = 404, description = "`request_closed`: this request is no longer open; no such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn answer_edit_request(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _sub)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let _req: EditAnswer = parse_body(body)?;
    Err(domain(SheetsHttpError::NotImplemented))
}
