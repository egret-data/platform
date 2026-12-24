//! S5 live stream of a workbook (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §6,
//! §9.3).
//!
//! B1 froze the contract: the handler answers `501 not_implemented`. B4 builds the hub.

use axum::extract::{Path, Query};
use axum::response::Response;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::collab::dto::EditQuery;
use crate::routes_workbook::{domain, SheetsHttpError, SheetsResult};

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/stream",
    summary = "Live changes of a workbook",
    description = "Server-sent events (S5 spec §9.3): `hello`, `state`, `rev`, `refresh`, `comments`, `trashed`, `revoked`, `bye`. They say what kind of thing changed, never a value; read through the usual routes. A client ignores unknown events. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        EditQuery,
    ),
    responses(
        (status = 200, description = "An event stream; `hello` carries the `EditState`, `rev` a `StreamRev`, `refresh` a `StreamRefresh`, `bye` a `StreamBye`", content_type = "text/event-stream", body = String),
        (status = 400, description = "`invalid_input`: `client` is missing or not a UUID", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 429, description = "`too_many_streams`: this server serves its `max_streams`; poll instead", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn open_stream(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    Query(_query): Query<EditQuery>,
) -> SheetsResult<Response> {
    Err(domain(SheetsHttpError::NotImplemented))
}
