//! S5 edit lease routes (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §4, §9.1).
//!
//! B2 builds the state, start, renew and release, and the lease answer of guarded writes; B3
//! take over, requests and move here. Lease logic stays here and in `lease.rs` (§12).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::{DateTime, Utc};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::collab::dto::{
    EditAnswer, EditCan, EditClient, EditGrant, EditHandover, EditHold, EditHolder, EditMode,
    EditQuery, EditRequest, EditState, EditStatus, Person,
};
use crate::collab::hub::DocCounters;
use crate::collab::lease::{
    self, AnswerOutcome, AskOutcome, HandoverOutcome, LeaseRequest, LeaseRow, LeaseUser,
    StartOutcome, WriteGuard,
};
use crate::dto::{ValidationError, Workbook};
use crate::routes_workbook::{
    domain, object_allowed, object_ref_for, owner_or_manage, parse_body, resolve, SheetsHttpError,
    SheetsResult, PERM_READ, PERM_WRITE,
};
use crate::{audit, store, SheetsApiState};

/// `X-Egret-Sheet-Lease`: the lease id of the writing tab (§9.1).
pub const LEASE_HEADER: &str = "x-egret-sheet-lease";
/// `X-Egret-Sheet-Write`: an id per write, to tell a retry from a new write (§5.2).
pub const WRITE_HEADER: &str = "x-egret-sheet-write";

fn uuid_header(headers: &HeaderMap, name: &'static str, field: &str) -> SheetsResult<Option<Uuid>> {
    let Some(raw) = headers.get(name) else {
        return Ok(None);
    };
    // The message never echoes the value: it may be a lease id.
    raw.to_str()
        .ok()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .map(Some)
        .ok_or_else(|| {
            domain(SheetsHttpError::Validation(ValidationError::new(
                field,
                format!("{field} must be a UUID"),
            )))
        })
}

/// The lease headers of a guarded write (§9.1): both optional UUIDs, malformed is
/// `400 invalid_input`.
pub(crate) fn write_guard(ctx: &WorkspaceContext, headers: &HeaderMap) -> SheetsResult<WriteGuard> {
    Ok(WriteGuard {
        user: ctx.principal.user_id,
        lease: uuid_header(headers, LEASE_HEADER, "X-Egret-Sheet-Lease")?,
        write_id: uuid_header(headers, WRITE_HEADER, "X-Egret-Sheet-Write")?,
    })
}

fn edit_request(r: &LeaseRequest) -> EditRequest {
    EditRequest {
        id: r.id,
        user: person(&r.user),
        expires_in_ms: r.expires_in_ms,
        can_start: r.can_start,
    }
}

fn person(u: &LeaseUser) -> Person {
    Person {
        id: u.user,
        name: u.display_name(),
    }
}

/// What one receiver may do, as far as the `EditState` shows it. Asked once per request, or
/// once per stream check (§6.3); never shared between receivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EditRights {
    /// `sheet:write` on the workbook.
    pub write: bool,
    /// Owner of the workbook or `sheet:manage` on it.
    pub owner_or_manage: bool,
    /// May write comments (§7.3): `sheet:comment`, or `sheet:write` on the workbook.
    pub comment: bool,
}

/// The parts of an `EditState` that do not depend on the receiver.
pub(crate) struct EditFacts<'a> {
    pub mode: EditMode,
    pub row: &'a LeaseRow,
    pub counters: DocCounters,
    pub refresh_point_at: Option<DateTime<Utc>>,
    pub refresh_min_ms: u64,
}

fn holder_is_other(row: &LeaseRow, me: Uuid) -> bool {
    row.live && row.holder.as_ref().is_some_and(|h| h.user != me)
}

/// The lease as user `me` sees it from `client` (§9.2). Pure: no database, no permission call.
pub(crate) fn build_state(
    me: Uuid,
    client: Option<Uuid>,
    rights: EditRights,
    facts: &EditFacts<'_>,
) -> EditState {
    // Nobody holds anything in co-edit mode, whatever is left of a lease.
    let nobody = LeaseRow::default();
    let row = match facts.mode {
        EditMode::Lease => facts.row,
        EditMode::Coedit => &nobody,
    };
    let write = rights.write;
    let holder = row
        .holder
        .as_ref()
        .filter(|_| row.live)
        .map(|h| EditHolder {
            user: person(h),
            you: h.user == me,
            this_client: h.user == me && Some(h.client) == client,
        });
    let handover = row.handover.as_ref().map(|h| EditHandover {
        to: person(&h.to),
        this_client: h.to.user == me && Some(h.to.client) == client,
        reason: h.reason,
        ready: h.ready,
        remaining_ms: h.remaining_ms,
    });
    let (status, remaining_ms) = if holder.is_some() {
        (EditStatus::Held, row.remaining_ms)
    } else if let Some(h) = &row.handover {
        (EditStatus::Reserved, Some(h.remaining_ms))
    } else {
        (EditStatus::Free, None)
    };
    let mine = holder.as_ref().is_some_and(|h| h.this_client);
    let receiver = handover.as_ref().is_some_and(|h| h.this_client && h.ready);
    let can_edit = write && (status == EditStatus::Free || mine || receiver);
    let take_over = write && holder_is_other(row, me) && rights.owner_or_manage;
    // §4.4: the holder sees every ask, an asker only their own; nobody else sees any.
    let you_hold = holder.as_ref().is_some_and(|h| h.you);
    let requests: Vec<EditRequest> = row
        .requests
        .iter()
        .filter(|r| you_hold || r.user.user == me)
        .map(edit_request)
        .collect();
    let idle_ms = if you_hold || !requests.is_empty() {
        row.idle_ms
    } else {
        None
    };
    EditState {
        mode: facts.mode,
        status,
        holder,
        remaining_ms,
        idle_ms,
        handover,
        requests,
        can: EditCan {
            edit: can_edit,
            take_over,
            // S5 B6: comments follow their cells, so they are on for whoever may write them
            // (§7.3). Readers without it still read the threads.
            comment: rights.comment,
        },
        rev: facts.counters.rev,
        version: facts.counters.version,
        layout_rev: facts.counters.layout_rev,
        doc_rev: facts.counters.doc_rev,
        refresh_point_at: facts.refresh_point_at,
        refresh_min_ms: facts.refresh_min_ms,
    }
}

/// The document counters of `wb`.
pub(crate) fn counters_of(wb: &Workbook) -> DocCounters {
    DocCounters {
        rev: wb.rev,
        version: wb.version,
        layout_rev: wb.layout_rev,
        doc_rev: wb.doc_rev,
    }
}

/// The lease as `ctx` sees it from `client` (§9.2). `write`: the caller has `sheet:write`.
/// Asks owner/manage only when it matters (someone else holds the lease).
pub(crate) async fn edit_state(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    row: &LeaseRow,
    client: Option<Uuid>,
    write: bool,
) -> SheetsResult<EditState> {
    let me = ctx.principal.user_id.0;
    let owner_or_manage = write && holder_is_other(row, me) && owner_or_manage(st, ctx, wb).await?;
    let refresh_point_at = store::policy_get(&st.db.pool, wb.id)
        .await?
        .and_then(|p| p.point_at);
    let mode = crate::coedit::mode_of(st, ctx.workspace_id).await?;
    let facts = EditFacts {
        mode,
        row,
        counters: counters_of(wb),
        refresh_point_at,
        refresh_min_ms: match mode {
            EditMode::Coedit => crate::collab::hub::coedit_refresh_min_ms(
                &st.sheets.gate,
                wb.id,
                st.hub.streams(wb.id),
            ),
            EditMode::Lease => st.hub.refresh_min_ms(wb.id),
        },
    };
    Ok(build_state(
        me,
        client,
        EditRights {
            write,
            owner_or_manage,
            comment: crate::collab::comments::may_comment(st, ctx, write).await?,
        },
        &facts,
    ))
}

/// `409 edit_locked` for a refused start or write.
fn locked_error(state: EditState) -> ApiError<SheetsHttpError> {
    let holder = match (&state.holder, &state.handover) {
        (Some(h), _) if h.you => None,
        (Some(h), _) => Some(h.user.name.clone()),
        (None, Some(h)) if h.to.id != Uuid::nil() => Some(h.to.name.clone()),
        _ => None,
    };
    domain(SheetsHttpError::EditLocked {
        holder,
        state: Box::new(state),
    })
}

/// The answer to a guarded write the lease refused (§4.5): `409 edit_locked` or `edit_lost`,
/// with the state as the writer sees it. The workbook is read again for its counters.
pub(crate) async fn lease_refused(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    row: LeaseRow,
    lost: bool,
) -> ApiError<SheetsHttpError> {
    let state = async {
        let wb = store::get(&st.db, ctx.workspace_id, id)
            .await?
            .ok_or_else(|| Error::NotFound("sheet".into()))?;
        edit_state(st, ctx, &wb, &row, None, true).await
    };
    match state.await {
        Ok(state) if lost => domain(SheetsHttpError::EditLost {
            state: Box::new(state),
        }),
        Ok(state) => locked_error(state),
        Err(e) => e,
    }
}

/// The workbook of an edit route and whether the caller may write it: `404` for another
/// workspace, a trashed workbook, or one the caller cannot read (§9, §11.2).
pub(crate) async fn edit_target(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> SheetsResult<(Workbook, bool)> {
    let (obj, wb) = resolve(st, ctx, id).await?;
    if wb.deleted_at.is_some() || !object_allowed(st, ctx, PERM_READ, obj.clone()).await? {
        return Err(Error::NotFound("sheet".into()).into());
    }
    let write = object_allowed(st, ctx, PERM_WRITE, object_ref_for(ctx, &wb)).await?;
    drop(obj);
    Ok((wb, write))
}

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
        (status = 200, description = "The lease and document counters for this receiver", body = EditState,
         examples(
            ("coedit" = (summary = "Edited together, for a person who can write", value = json!({
                "mode": "coedit", "status": "free", "holder": null, "remaining_ms": null,
                "idle_ms": null, "handover": null, "requests": [],
                "can": { "edit": true, "take_over": false, "comment": true },
                "rev": 4182, "version": 96, "layout_rev": 4100, "doc_rev": 4170,
                "refresh_point_at": null, "refresh_min_ms": 250 }))),
            ("lease" = (summary = "One editor at a time, free", value = json!({
                "status": "free", "holder": null, "remaining_ms": null, "idle_ms": null,
                "handover": null, "requests": [],
                "can": { "edit": true, "take_over": false, "comment": true },
                "rev": 7, "version": 2, "layout_rev": 1, "doc_rev": 1,
                "refresh_point_at": null, "refresh_min_ms": 1000 }))),
         )),
        (status = 400, description = "`invalid_input`: `client` is missing or not a UUID", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_edit(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Query(query): Query<EditQuery>,
) -> SheetsResult<Json<EditState>> {
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let row = lease::state(&st.db, id).await?;
    Ok(Json(
        edit_state(&st, &ctx, &wb, &row, Some(query.client), write).await?,
    ))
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn start_edit(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditGrant>> {
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let req: EditClient = parse_body(body)?;
    if !write {
        return Err(Error::Forbidden.into());
    }
    let user = ctx.principal.user_id;
    match lease::start(&st.db, ctx.workspace_id, id, user, req.client).await? {
        StartOutcome::Granted {
            lease_id,
            via,
            from_user,
            version,
        } => {
            if let Some(via) = via {
                let mut detail = json!({ "via": via.as_str() });
                if let Some(from) = from_user {
                    detail["from_user"] = json!(from);
                }
                audit::emit(&st.audit, &ctx, audit::EDIT_START, id, version, detail);
            }
            // Read after the grant: the counters include every write accepted before it.
            let wb = store::get(&st.db, ctx.workspace_id, id)
                .await?
                .ok_or_else(|| Error::NotFound("sheet".into()))?;
            let row = lease::state(&st.db, id).await?;
            let state = edit_state(&st, &ctx, &wb, &row, Some(req.client), write).await?;
            Ok(Json(EditGrant {
                lease_id,
                renew_every_ms: lease::RENEW_EVERY_MS,
                state,
            }))
        }
        StartOutcome::Locked { .. } => {
            let row = lease::state(&st.db, id).await?;
            let state = edit_state(&st, &ctx, &wb, &row, Some(req.client), write).await?;
            Err(locked_error(state))
        }
        StartOutcome::NotFound => Err(Error::NotFound("sheet".into()).into()),
    }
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn renew_edit(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let req: EditHold = parse_body(body)?;
    let user = ctx.principal.user_id;
    // §4.3: the renewal checks `sheet:write` again; without it the lease ends.
    let renewed = if write {
        lease::renew(&st.db, id, user, req.client, req.lease_id).await?
    } else {
        lease::revoke(&st.db, id, user, req.client, req.lease_id).await?;
        false
    };
    let row = lease::state(&st.db, id).await?;
    let state = edit_state(&st, &ctx, &wb, &row, Some(req.client), write).await?;
    if !renewed {
        return Err(domain(SheetsHttpError::EditLost {
            state: Box::new(state),
        }));
    }
    Ok(Json(state))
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn release_edit(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<StatusCode> {
    edit_target(&st, &ctx, id).await?;
    let req: EditHold = parse_body(body)?;
    lease::release(&st.db, id, ctx.principal.user_id, req.client, req.lease_id).await?;
    Ok(StatusCode::NO_CONTENT)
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn take_over_edit(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let req: EditClient = parse_body(body)?;
    if !write || !owner_or_manage(&st, &ctx, &wb).await? {
        return Err(domain(SheetsHttpError::TakeOverForbidden));
    }
    let user = ctx.principal.user_id;
    match lease::take_over(&st.db, ctx.workspace_id, id, user, req.client).await? {
        HandoverOutcome::Begun { from_user, version } => {
            let mut detail = json!({});
            if let Some(from) = from_user {
                detail["from_user"] = json!(from);
            }
            audit::emit(&st.audit, &ctx, audit::EDIT_TAKE_OVER, id, version, detail);
        }
        HandoverOutcome::Free | HandoverOutcome::Locked => {}
        HandoverOutcome::NotFound => return Err(Error::NotFound("sheet".into()).into()),
    }
    let row = lease::state(&st.db, id).await?;
    Ok(Json(
        edit_state(&st, &ctx, &wb, &row, Some(req.client), write).await?,
    ))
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn move_edit_here(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let req: EditClient = parse_body(body)?;
    if !write {
        return Err(Error::Forbidden.into());
    }
    let user = ctx.principal.user_id;
    let outcome = lease::move_here(&st.db, ctx.workspace_id, id, user, req.client).await?;
    if outcome == HandoverOutcome::NotFound {
        return Err(Error::NotFound("sheet".into()).into());
    }
    let row = lease::state(&st.db, id).await?;
    let state = edit_state(&st, &ctx, &wb, &row, Some(req.client), write).await?;
    if outcome == HandoverOutcome::Locked {
        return Err(locked_error(state));
    }
    Ok(Json(state))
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn create_edit_request(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<EditRequest>)> {
    let (_wb, write) = edit_target(&st, &ctx, id).await?;
    let req: EditClient = parse_body(body)?;
    if !write {
        return Err(Error::Forbidden.into());
    }
    let user = ctx.principal.user_id;
    match lease::ask(&st.db, ctx.workspace_id, id, user, req.client).await? {
        AskOutcome::Open(r) => Ok((StatusCode::CREATED, Json(edit_request(&r)))),
        AskOutcome::TooMany => Err(domain(SheetsHttpError::TooManyEditRequests)),
        AskOutcome::NotFound => Err(Error::NotFound("sheet".into()).into()),
    }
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_edit_request(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, request)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    edit_target(&st, &ctx, id).await?;
    if !lease::withdraw(&st.db, id, ctx.principal.user_id, request).await? {
        return Err(Error::NotFound("edit request".into()).into());
    }
    Ok(StatusCode::NO_CONTENT)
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn answer_edit_request(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, request)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<EditState>> {
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let req: EditAnswer = parse_body(body)?;
    let user = ctx.principal.user_id;
    let outcome = lease::answer(
        &st.db,
        ctx.workspace_id,
        id,
        user,
        req.client,
        req.lease_id,
        request,
        req.give,
    )
    .await?;
    match outcome {
        AnswerOutcome::Done => {}
        AnswerOutcome::NotHolder => return Err(Error::Forbidden.into()),
        AnswerOutcome::Closed => return Err(domain(SheetsHttpError::RequestClosed)),
        AnswerOutcome::NotFound => return Err(Error::NotFound("sheet".into()).into()),
    }
    let row = lease::state(&st.db, id).await?;
    Ok(Json(
        edit_state(&st, &ctx, &wb, &row, Some(req.client), write).await?,
    ))
}
