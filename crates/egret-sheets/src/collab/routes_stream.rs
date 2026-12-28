//! S5 live stream of a workbook (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §6,
//! §9.3).
//!
//! A stream says *that* something changed, never a value: counters, the lease as this
//! receiver may see it (never `lease_id`), the refresh point time. The receiver reads the
//! rest through the usual routes, which apply its filters and masks.
//!
//! Cost (B4, closing S3 of the review): the rights of a receiver are asked when the stream
//! opens and at each check (every 30 s), never per event. An event builds each receiver's
//! `EditState` from the hub's shared state and that receiver's own rights, with no database
//! read and no permission call. One receiver's rights are never used for another.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use egret_core::http::ErrorBody;
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use egret_workspace::model::workspace_role_rank;
use futures_util::stream::{self, Stream};
use serde::Serialize;
use serde_json::json;
use tokio::time::Instant;
use uuid::Uuid;

use crate::coedit::dto as coedit_dto;
use crate::collab::dto::{EditMode, EditState, StreamBye, StreamRefresh, StreamRev};
use crate::collab::hub::{LiveKind, LiveSnapshot, LiveWatch, TooManyStreams};
use crate::collab::routes_edit::{build_state, edit_target, EditFacts, EditRights};
use crate::dto::ValidationError;
use crate::routes_workbook::{
    domain, object_allowed, object_ref_for, owner_or_manage, SheetsHttpError, SheetsResult,
    PERM_READ, PERM_WRITE,
};
use crate::{settings, store, SheetsApiState};

/// `bye`'s `retry_ms`.
pub const RETRY_MS: u64 = 1_000;

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/stream",
    summary = "Live changes of a workbook",
    description = "Server-sent events: `hello`, `state`, `rev`, `refresh`, `comments`, `trashed`, `revoked`, `bye`; where the workbook is edited together also `edits` (an `EditsEvent`), `presence` (a `PresenceEvent`) and `resync` (a `ResyncEvent`), not sent yet. They say what kind of thing changed, never a value; read through the usual routes. A client ignores unknown events. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        coedit_dto::StreamQuery,
    ),
    responses(
        (status = 200, description = "An event stream; `hello` carries the `EditState`, `rev` a `StreamRev`, `refresh` a `StreamRefresh`, `bye` a `StreamBye`", content_type = "text/event-stream", body = String,
         examples(
            ("edits" = (summary = "Someone wrote: rows came, cells moved and changed", value = json!(coedit_dto::EDITS_EXAMPLE))),
            ("presence" = (summary = "Someone is typing in a cell", value = json!(coedit_dto::PRESENCE_EXAMPLE))),
            ("presence_left" = (summary = "Someone left", value = json!(coedit_dto::LEFT_EXAMPLE))),
            ("resync" = (summary = "Read the workbook again", value = json!(coedit_dto::RESYNC_EXAMPLE))),
         )),
        (status = 400, description = "`invalid_input`: `client` is missing or not a UUID", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such workbook, or you cannot read it", body = ErrorBody),
        (status = 429, description = "`too_many_streams`: this server serves its `max_streams`; poll instead", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "`not_implemented`: `from` where the workbook is edited together: part of the contract, not built yet", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); `stream_not_ready`: the server could not start the stream in time, poll instead", body = ErrorBody),
    ),
)]
pub(crate) async fn open_stream(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    headers: HeaderMap,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Query(raw): Query<HashMap<String, String>>,
) -> SheetsResult<Response> {
    let token = egret_auth::cookie::session_token(&headers).ok_or(Error::Unauthorized)?;
    let client = raw
        .get("client")
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| ValidationError::new("client", "client is missing or not a UUID"))?;
    let (wb, write) = edit_target(&st, &ctx, id).await?;
    let mode = crate::coedit::mode_of(&st, ctx.workspace_id).await?;
    let from = match raw.get("from") {
        None => None,
        Some(text) => match text.parse::<i64>() {
            Ok(rev) if rev >= 1 => Some(rev),
            // With one editor at a time `from` is ignored, as before co-editing.
            _ if mode == EditMode::Lease => None,
            _ => return Err(ValidationError::new("from", "from is a revision number").into()),
        },
    };
    // Built by co-editing T10.
    if mode == EditMode::Coedit && from.is_some() {
        return Err(domain(SheetsHttpError::NotImplemented));
    }
    let rights = EditRights {
        write,
        // Only a writer can take over, so a reader pays no manage check: opening stays at 3 calls.
        owner_or_manage: write && owner_or_manage(&st, &ctx, &wb).await?,
        comment: crate::collab::comments::may_comment(&st, &ctx, write).await?,
    };
    let mut watch = st
        .hub
        .watch(id, ctx.principal.user_id)
        .await
        .map_err(|TooManyStreams| domain(SheetsHttpError::TooManyStreams))?;
    let times = st.hub.times();
    // A hub that cannot read (the database is slow or gone) must not hold the request, and the
    // place, for ever: on a timeout `watch` drops here and frees its place.
    let first = match tokio::time::timeout(times.ready, watch.ready()).await {
        Ok(Some(first)) => first,
        Ok(None) => return Err(Error::Internal(anyhow::anyhow!("sheets hub stopped")).into()),
        Err(_) => return Err(domain(SheetsHttpError::StreamNotReady)),
    };
    let mut live = Live {
        st,
        token,
        user: ctx.principal.user_id.0,
        ctx,
        rights,
        mode,
        client,
        watch,
        last: first.clone(),
        last_state: None,
        next_id: 0,
        deadline: Instant::now() + times.max_life,
        recheck_at: Instant::now() + times.recheck,
        recheck_every: times.recheck,
        queue: VecDeque::new(),
        done: false,
    };
    if first.counters.is_none() || first.trashed {
        live.end("trashed", &json!({}));
    } else {
        let hello = live.state(&first);
        live.last_state = Some(timeless(&hello));
        live.push("hello", &hello);
    }
    let sse = Sse::new(live.into_stream()).keep_alive(
        KeepAlive::new()
            .interval(times.keep_alive)
            .text("keep-alive"),
    );
    let mut res = sse.into_response();
    let h = res.headers_mut();
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(res)
}

/// The outcome of a re-check.
enum Check {
    Ok(Box<WorkspaceContext>, EditRights, EditMode),
    Revoked,
    Trashed,
}

/// One open stream. Owns its hub place: dropping the stream (the client went away, the
/// server stopped) drops the [`LiveWatch`] and frees the place at once.
struct Live {
    st: SheetsApiState,
    token: String,
    user: Uuid,
    ctx: WorkspaceContext,
    rights: EditRights,
    mode: EditMode,
    client: Uuid,
    watch: LiveWatch,
    last: Arc<LiveSnapshot>,
    /// The last `EditState` sent, without its times and counters.
    last_state: Option<EditState>,
    next_id: u64,
    deadline: Instant,
    recheck_at: Instant,
    recheck_every: Duration,
    queue: VecDeque<Event>,
    done: bool,
}

/// An `EditState` without what moves by itself (times) or has its own event (counters), to
/// tell whether a receiver's view of the lease changed.
fn timeless(s: &EditState) -> EditState {
    let mut s = s.clone();
    s.remaining_ms = None;
    s.idle_ms = None;
    if let Some(h) = s.handover.as_mut() {
        h.remaining_ms = 0;
    }
    for r in &mut s.requests {
        r.expires_in_ms = 0;
    }
    s.rev = 0;
    s.version = 0;
    s.layout_rev = 0;
    s.doc_rev = 0;
    s.refresh_point_at = None;
    s.refresh_min_ms = 0;
    s
}

impl Live {
    fn push<T: Serialize>(&mut self, name: &str, data: &T) {
        self.next_id += 1;
        match Event::default()
            .event(name)
            .id(self.next_id.to_string())
            .json_data(data)
        {
            Ok(ev) => self.queue.push_back(ev),
            Err(e) => tracing::warn!(error = %e, "sheets stream: event not encoded"),
        }
    }

    /// The last event: the stream ends after it.
    fn end<T: Serialize>(&mut self, name: &str, data: &T) {
        self.push(name, data);
        self.done = true;
    }

    fn bye(&mut self) {
        self.end("bye", &StreamBye { retry_ms: RETRY_MS });
    }

    /// This receiver's `EditState` from the shared snapshot. No database, no permission call.
    fn state(&self, snap: &LiveSnapshot) -> EditState {
        let facts = EditFacts {
            mode: self.mode,
            row: &snap.lease,
            counters: snap.counters.unwrap_or_default(),
            refresh_point_at: snap.refresh_point_at,
            refresh_min_ms: self.st.hub.refresh_min_ms(self.watch.workbook()),
        };
        build_state(self.user, Some(self.client), self.rights, &facts)
    }

    fn send_state(&mut self, snap: &LiveSnapshot, force: bool) {
        let state = self.state(snap);
        let key = timeless(&state);
        if force || self.last_state.as_ref() != Some(&key) {
            self.last_state = Some(key);
            self.push("state", &state);
        }
    }

    /// The events a new snapshot gives, against the last one this stream saw.
    fn on_snapshot(&mut self, snap: Arc<LiveSnapshot>) {
        if snap.counters.is_none() || snap.trashed {
            self.end("trashed", &json!({}));
            return;
        }
        let prev = self.last.clone();
        let heard = |k: LiveKind| snap.seq[k.index()] > prev.seq[k.index()];
        if let Some(c) = snap
            .counters
            .filter(|c| heard(LiveKind::Rev) || prev.counters != Some(*c))
        {
            let rev = StreamRev {
                rev: c.rev,
                version: c.version,
                layout_rev: c.layout_rev,
                doc_rev: c.doc_rev,
                refresh_min_ms: self.st.hub.refresh_min_ms(self.watch.workbook()),
            };
            self.push("rev", &rev);
        }
        // A lease event is sent even when this receiver's view looks the same: an ask that was
        // replaced keeps its shape but has a new id.
        self.send_state(&snap, heard(LiveKind::Lease));
        if heard(LiveKind::Refresh) || prev.refresh_point_at != snap.refresh_point_at {
            let refresh = StreamRefresh {
                refresh_point_at: snap.refresh_point_at,
            };
            self.push("refresh", &refresh);
        }
        if heard(LiveKind::Comments) {
            self.push("comments", &json!({}));
        }
        self.last = snap;
    }

    async fn on_recheck(&mut self) {
        self.recheck_at += self.recheck_every;
        match recheck(&self.st, &self.token, &self.ctx, self.watch.workbook()).await {
            Ok(Check::Ok(ctx, rights, mode)) => {
                self.ctx = *ctx;
                if (rights, mode) != (self.rights, self.mode) {
                    (self.rights, self.mode) = (rights, mode);
                    let snap = self.last.clone();
                    self.send_state(&snap, false);
                }
            }
            Ok(Check::Revoked) => self.end("revoked", &json!({})),
            Ok(Check::Trashed) => self.end("trashed", &json!({})),
            Err(e) => {
                // The client reconnects; the error stays in the log, not in the stream.
                tracing::warn!(error = ?e, "sheets stream: re-check failed");
                self.bye();
            }
        }
    }

    /// Waits for the next thing that gives an event.
    async fn step(&mut self) {
        let stop = self.st.hub.stop_token().clone();
        tokio::select! {
            biased;
            () = stop.cancelled() => self.bye(),
            () = tokio::time::sleep_until(self.deadline) => self.bye(),
            () = tokio::time::sleep_until(self.recheck_at) => self.on_recheck().await,
            changed = self.watch.receiver().changed() => match changed {
                Ok(()) => {
                    let snap = self.watch.receiver().borrow_and_update().clone();
                    self.on_snapshot(snap);
                }
                Err(_) => self.bye(),
            },
        }
    }

    fn into_stream(self) -> impl Stream<Item = Result<Event, Infallible>> + Send {
        stream::unfold(self, |mut live| async move {
            loop {
                if let Some(ev) = live.queue.pop_front() {
                    return Some((Ok(ev), live));
                }
                if live.done {
                    return None;
                }
                live.step().await;
            }
        })
    }
}

/// The §6.3 check, without extending the session: the session is still valid and the same
/// person, the user active, the workspace active with the feature on, the person still a
/// member (or a guest with a grant there), and `sheet:read` on this workbook.
async fn recheck(
    st: &SheetsApiState,
    token: &str,
    was: &WorkspaceContext,
    id: Uuid,
) -> SheetsResult<Check> {
    let Some(principal) = st.sessions.peek(token).await? else {
        return Ok(Check::Revoked);
    };
    if principal.user_id != was.principal.user_id {
        return Ok(Check::Revoked);
    }
    let ws = was.workspace_id;
    if let Some(scope) = principal
        .impersonator
        .as_ref()
        .and_then(|i| i.workspace_scope)
    {
        if scope != ws {
            return Ok(Check::Revoked);
        }
    }
    let active = st
        .workspaces
        .get_by_id(ws)
        .await?
        .is_some_and(|w| w.status == "active");
    if !active
        || st
            .workspaces
            .disabled_features(ws)
            .await?
            .contains(settings::FEATURE)
    {
        return Ok(Check::Revoked);
    }
    // The same role choice as the `WsContext` extractor.
    let workspace_role = if principal.is_platform_admin() {
        "platform_admin".to_string()
    } else {
        let roles = st.authz.workspace_roles_for(principal.user_id, ws).await?;
        match roles.into_iter().max_by_key(|r| workspace_role_rank(r)) {
            Some(r) => r,
            None if st
                .authz
                .has_object_grant_in_workspace(principal.user_id, ws)
                .await? =>
            {
                "object_guest".to_string()
            }
            None => return Ok(Check::Revoked),
        }
    };
    let ctx = WorkspaceContext {
        workspace_id: ws,
        principal,
        workspace_role,
    };
    // Deleted for good (or with its workspace) while the stream was open: same end as trashed.
    let Some(wb) = store::get(&st.db, ws, id).await? else {
        return Ok(Check::Trashed);
    };
    if wb.deleted_at.is_some() {
        return Ok(Check::Trashed);
    }
    if !object_allowed(st, &ctx, PERM_READ, object_ref_for(&ctx, &wb)).await? {
        return Ok(Check::Revoked);
    }
    let write = object_allowed(st, &ctx, PERM_WRITE, object_ref_for(&ctx, &wb)).await?;
    let rights = EditRights {
        write,
        owner_or_manage: write && owner_or_manage(st, &ctx, &wb).await?,
        comment: crate::collab::comments::may_comment(st, &ctx, write).await?,
    };
    let mode = crate::coedit::mode_of(st, ws).await?;
    Ok(Check::Ok(Box::new(ctx), rights, mode))
}
