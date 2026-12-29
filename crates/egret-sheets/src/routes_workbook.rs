//! S1 workbook and data-tab handlers for Egret Sheets (`/api/v1/ws/{ws}/sheets…`), mounted by
//! [`crate::routes`].
//!
//! Task B3 implements workbook CRUD, versions, trash and audit; B4 open, refresh
//! and the first-screen window; B5 sorted, filtered and deep windows over the
//! boundary index, `202 building` and window-build cancel ([`crate::deep`]); B6
//! count, summary, edge and the index eviction on refresh.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::header::ETAG;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::authz::{require, require_object, Decision, ObjectRef, Pdp, Resource, Subject};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Ack, Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::collab::routes_edit::{lease_refused, write_guard};
use crate::dto::*;
use crate::index::{BoundaryIndex, BuildOutcome, CacheStatus, IndexScope, BOUNDARY_STEP};
use crate::resolved::TabQueryError;
use crate::session::{SessionClaims, SessionError, SessionSigner};
use crate::sheet::large_body::NoPlace;
use crate::source::{self, ResolvedSource, SourceError};
use crate::tab::ViewerExec;
use crate::window::{self, FIRST_SCREEN_ROWS};
use crate::{audit, calc, cond_view, doc, refresh, settings, store};
use crate::{count, edge, seek, summary, tab};
use egret_query_api::{Engine, Limits, QueryExecPort};
use std::collections::BTreeMap;

pub(crate) const PERM_READ: &str = "sheet:read";
pub(crate) const PERM_WRITE: &str = "sheet:write";
pub(crate) const PERM_MANAGE: &str = "sheet:manage";
/// Workspace admin: the permission behind the Workspace settings pages.
const PERM_WS_ADMIN: &str = "workspace:manage_members";

/// Shared state for the sheets routes.
#[derive(Clone)]
pub struct SheetsApiState {
    pub db: egret_metastore::Db,
    pub sessions: egret_auth::session::SessionService,
    pub workspaces: egret_workspace::workspaces::WorkspaceRepo,
    pub authz: egret_workspace::rbac::Authorizer,
    pub pdp: Arc<dyn Pdp>,
    pub audit: egret_audit::AuditSink,
    /// Runs source SQL as the viewer (Ranger/Cedar row filters and masks apply).
    pub exec: Arc<dyn QueryExecPort>,
    /// Signs and checks open/window session tokens (key derived from `security.secret_key`).
    pub signer: SessionSigner,
    /// Boundary-index cache and cancellable builds for windows past the first screen.
    pub windows: crate::deep::WindowService,
    /// Sheet-tab models (per-viewer cache) and the cell limits.
    pub sheets: crate::sheet::SheetService,
    /// S5 live hub of this replica: one listener, the stream places and their limits.
    pub hub: crate::collab::hub::LiveHub,
}

impl Default for SheetsApiState {
    fn default() -> Self {
        let db = egret_metastore::Db::connect_lazy("postgres://postgres@localhost/postgres")
            .expect("valid lazy postgres url");
        let (audit, _rx) = egret_audit::AuditSink::new(16);
        let sheets = crate::sheet::SheetService::default();
        let gate = sheets.gate.clone();
        Self {
            sessions: egret_auth::session::SessionService::new(
                db.clone(),
                chrono::Duration::hours(1),
                chrono::Duration::minutes(5),
            ),
            workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
            authz: egret_workspace::rbac::Authorizer::new(db.clone()),
            pdp: Arc::new(DenyAllPdp),
            audit,
            exec: Arc::new(NoEngine),
            signer: SessionSigner::from_key(rand_key()),
            windows: crate::deep::WindowService::default(),
            sheets,
            hub: crate::collab::hub::LiveHub::new(
                db.clone(),
                0,
                tokio_util::sync::CancellationToken::new(),
            )
            .with_gate(gate),
            db,
        }
    }
}

/// A per-process random key, so a default state never signs with a known key.
fn rand_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    key
}

/// Default engine port: every call is a dependency failure.
struct NoEngine;

#[async_trait::async_trait]
impl QueryExecPort for NoEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: egret_core::UserId,
        _sql: &str,
    ) -> Result<Vec<egret_core::ColumnMeta>, Error> {
        Err(Error::DependencyUnavailable("query engine".into()))
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: egret_core::UserId,
        _sql: &str,
        _limits: Limits,
    ) -> Result<egret_core::TabularResult, Error> {
        Err(Error::DependencyUnavailable("query engine".into()))
    }
}

struct DenyAllPdp;

#[async_trait::async_trait]
impl Pdp for DenyAllPdp {
    async fn authorize(
        &self,
        _subject: &Subject,
        _action: &str,
        _resource: &Resource,
    ) -> egret_core::Result<Decision> {
        Ok(Decision {
            allow: false,
            reasons: Vec::new(),
        })
    }
}

impl axum::extract::FromRef<SheetsApiState> for egret_auth::session::SessionService {
    fn from_ref(s: &SheetsApiState) -> Self {
        s.sessions.clone()
    }
}
impl axum::extract::FromRef<SheetsApiState> for egret_workspace::workspaces::WorkspaceRepo {
    fn from_ref(s: &SheetsApiState) -> Self {
        s.workspaces.clone()
    }
}
impl axum::extract::FromRef<SheetsApiState> for egret_workspace::rbac::Authorizer {
    fn from_ref(s: &SheetsApiState) -> Self {
        s.authz.clone()
    }
}

/// Failures the sheets API adds to the shared error taxonomy.
#[derive(Debug)]
pub enum SheetsHttpError {
    /// 501: the route is part of the frozen contract and not built yet.
    NotImplemented,
    /// 400: a DTO failed validation (`invalid_input`, naming the field).
    Validation(ValidationError),
    /// 428: a save without `If-Match`.
    PreconditionRequired,
    /// 409 `version_conflict`: the workbook moved on since the caller read it.
    /// `applied`: the last accepted write carried this request's `X-Egret-Sheet-Write` and
    /// was made by this user (S5 spec §5.2), so a retry can stop.
    VersionConflict { current_rev: i64, applied: bool },
    /// 413: the request body is over the sheets body limit.
    PayloadTooLarge,
    /// 429 `too_many_large_edits`: no place for another body over the normal limit (G6).
    TooManyLargeEdits(NoPlace),
    /// 408 `body_timeout`: a body over the normal limit did not arrive in time (G6).
    BodyTimeout,
    /// 409: permanent delete of a workbook that is not in the trash.
    NotTrashed,
    /// 403 `source_forbidden`: the viewer may not read the tab's source.
    SourceForbidden { object: String },
    /// 400 `source_missing`: the engine could not read a source a table was to be made of; the
    /// message says which, without the engine's words.
    SourceMissing { message: String },
    /// 400 `invalid_session`: malformed, tampered or for another workbook/tab.
    InvalidSession,
    /// 403 `session_forbidden`: the session was issued to another viewer.
    SessionForbidden,
    /// 410 `session_expired`: open the tab again.
    SessionExpired,
    /// 400 `unsupported_engine`: count, summary and edge build Trino SQL, so a
    /// tab on another engine is refused rather than answered wrongly.
    UnsupportedEngine,
    /// 503 `window_build_too_large`: the engine ran out of memory building the row index.
    WindowBuildTooLarge,
    /// 503 `window_build_unavailable`: the boundary index could not be built (retryable).
    WindowBuildUnavailable,
    /// 503 `sheets_not_enabled`: the workspace has the `sheets` feature off.
    NotEnabled,
    /// 400 `invalid_op`: op `index` cannot apply; `reason` says why.
    InvalidOp { index: usize, reason: String },
    /// 400 `invalid_op` with `details.field`: a value op `index` names is not allowed (G7a).
    InvalidOpField {
        index: usize,
        field: String,
        reason: String,
    },
    /// 400 `merged_cell`: op `index` cuts through or writes into a merged area (G7a).
    MergedCell { index: usize, reason: String },
    /// 409 `object_overlap` (C3, one shape for every cause): op or object `index` would put a
    /// table or pivot over another object (`object` names it), over filled or merged cells
    /// (`object` is null), or cut across one with a merge or a line insert. The message is the
    /// reason.
    ObjectOverlap {
        index: usize,
        object: Option<String>,
        reason: String,
    },
    /// 409 `doc_schema`: an object op on a schema-1 document, or a save that would change a
    /// document's schema, reached a server that keeps documents at schema 1
    /// (`sheets.doc_schema = 1`, G2).
    DocSchema,
    /// 413 `sheet_too_large`: the workbook would hold more filled cells than `limit`.
    SheetTooLarge { limit: u64, would: u64 },
    /// 413 `sheet_too_large`: one request touches more cells than `limit`.
    TooManyCellsTouched { limit: u64, would: u64 },
    /// 503 `sheet_eval_timeout`: evaluation ran over the time cap.
    SheetEvalTimeout,
    /// 403 `paste_blocked`: op `index` pastes data-tab values and the workspace has
    /// `sheets.paste_from_data = block` (decision O2).
    PasteBlocked { index: usize },
    /// 400 `viz_field_missing`, `viz_aggregate_not_allowed`, `viz_source_missing` (spec §6.3):
    /// `fields` names the ids of a missing field.
    Viz {
        code: &'static str,
        message: String,
        fields: Vec<String>,
    },
    /// 409 `pivot_unavailable`: a chart's range holds a pivot that has no result for the viewer;
    /// 403 `source_forbidden` when that is because they may not read its source. The message is
    /// the pivot's own, `details` its `id`, `state` and `code`.
    PivotUnavailable(Box<crate::pivot_engine::PivotGap>),
    /// 400 `unsupported_engine`: pivots and charts build Trino SQL.
    VizUnsupportedEngine,
    /// 429 `too_many_runs`: the viewer already has the maximum of viz runs going.
    TooManyRuns,
    /// 503 `viz_timeout`: the engine took longer than the run timeout.
    VizTimeout,
    /// 422 `viz_too_heavy`: the engine refused the run for a resource limit (memory, CPU,
    /// scanned bytes, time), e.g. a count distinct over 10M rows on a small node. Carries the
    /// tab's noun (`"pivot"` or `"chart"`) for the sentence.
    VizTooHeavy(&'static str),
    /// 403 `not_owner`: only the owner sets or changes a workbook's schedule (S4 O2).
    NotOwner,
    /// 409 `refresh_running`: a refresh of this workbook is already running.
    RefreshRunning,
    /// 403 `schedules_blocked`: the workspace admin turned new refresh schedules off.
    SchedulesBlocked,
    /// 403 `export_forbidden`: the caller may read the workbook but lacks `sheet:export`.
    ExportForbidden,
    /// 429 `too_many_exports`: the caller already has 2 exports going.
    TooManyExports,
    /// 410 `export_gone`: the file was downloaded already or expired.
    ExportGone,
    /// 409 `export_not_ready`: the job is not `done` yet.
    ExportNotReady,
    /// 503 `export_unavailable`: this server has no object store for export files.
    ExportUnavailable,
    /// 409 `edit_locked` (S5 §9.4): someone else holds the lease (`holder` is their name), or
    /// the caller does in another tab (`None`). Carries the receiver's `state`.
    EditLocked {
        holder: Option<String>,
        state: Box<crate::collab::dto::EditState>,
    },
    /// 409 `edit_lost`: the caller's lease is gone. Carries the receiver's `state`.
    EditLost {
        state: Box<crate::collab::dto::EditState>,
    },
    /// 403 `take_over_forbidden`: only the owner or `sheet:manage` may take over.
    TakeOverForbidden,
    /// 409 `too_many_requests`: too many open requests for control.
    TooManyEditRequests,
    /// 404 `request_closed`: the request for control is no longer open.
    RequestClosed,
    /// 429 `too_many_streams`: this replica serves its `max_streams`; the client polls.
    TooManyStreams,
    /// 503 `stream_not_ready`: the hub's first read of the workbook did not come in time.
    StreamNotReady,
    /// 409 `place_moved`: lines moved since the client's `rev`; carries `layout_rev`.
    PlaceMoved { layout_rev: i64 },
    /// 404 `comment_gone`: deleted, or on a row the caller cannot see.
    CommentGone,
    /// 403 `comment_forbidden`: no `sheet:comment` on this workbook.
    CommentForbidden,
    /// 409 `comment_limit`: the workbook's thread limit, or a full thread (`thread`).
    CommentLimit { limit: u64, thread: bool },
    /// 429 `comment_rate`: too many comments in a short time.
    CommentRate,
    /// 400 `mention_no_access`: a mentioned person cannot open the workbook (or is unknown).
    MentionNoAccess,
    /// 404 `row_not_found`: no row with this key.
    RowNotFound,
    /// 409 `row_key_not_unique`: several rows share the key.
    RowKeyNotUnique,
    /// 409 `row_key_missing`: the table has no row key yet.
    RowKeyMissing,
    /// G6: an extract or its preview was refused.
    Extract(crate::routes_extract::ExtractRefused),
    /// 409 `op_rejected`: a batch does not fit what others changed since its `base_rev`.
    OpRejected(crate::coedit::dto::OpRejected),
    /// 409 `version_too_old`: `base_rev` is not in the log any more, or a version was restored
    /// since.
    VersionTooOld { current_rev: i64 },
    /// 409 `coedit_full`: [`crate::coedit::MAX_EDITORS`] people are editing.
    CoeditFull,
    /// 409 `coedit_active`: a document save where the workbook is edited together.
    CoeditActive,
    /// 409 `coedit_off`: a co-edit request where one person edits at a time.
    CoeditOff,
}

/// `export_forbidden` (S4 spec §6.3).
pub const EXPORT_FORBIDDEN_MESSAGE: &str = "You can open this workbook but not download its data. \
Ask a workspace admin for export rights.";
/// `unsupported_engine` of a pivot or chart.
pub(crate) const VIZ_ENGINE_MESSAGE: &str = "Pivots and charts need a Trino connection.";
/// `viz_timeout`.
pub(crate) const VIZ_TIMEOUT_MESSAGE: &str =
    "This pivot took more than 60 seconds. Add a filter or remove a field.";
/// `too_many_exports` (S4 spec §6.3).
pub const TOO_MANY_EXPORTS_MESSAGE: &str =
    "You already have 2 downloads in progress. Wait for one to finish.";
/// `export_gone` (S4 spec §6.3).
pub const EXPORT_GONE_MESSAGE: &str =
    "This download has expired or was already used. Export again.";

impl From<ValidationError> for SheetsHttpError {
    fn from(v: ValidationError) -> Self {
        Self::Validation(v)
    }
}

impl From<ValidationError> for ApiError<SheetsHttpError> {
    fn from(v: ValidationError) -> Self {
        ApiError::Domain(SheetsHttpError::Validation(v))
    }
}

/// The sentence of `422 viz_too_heavy` for a pivot or a chart (`noun`). Fixed: the engine's
/// words (operators, sizes, SQL) never reach a viewer.
pub(crate) fn viz_too_heavy(noun: &str) -> String {
    format!(
        "This {noun} needs more memory than the engine allows. Remove a count distinct or add a filter."
    )
}

pub(crate) fn domain(e: SheetsHttpError) -> ApiError<SheetsHttpError> {
    ApiError::Domain(e)
}

impl IntoResponse for SheetsHttpError {
    fn into_response(self) -> Response {
        match self {
            Self::Extract(e) => e.into_response(),
            Self::OpRejected(why) => {
                let who = why.by.as_ref().map_or("Someone", |p| p.name.as_str());
                s5_error(
                    StatusCode::CONFLICT,
                    "op_rejected",
                    format!("{who} changed this at the same time. Your change was not made."),
                    Some(serde_json::json!(why)),
                )
            }
            Self::VersionTooOld { current_rev } => s5_error(
                StatusCode::CONFLICT,
                "version_too_old",
                "This change is based on an old state of the workbook. Reload and enter it again."
                    .into(),
                Some(serde_json::json!({ "current_rev": current_rev })),
            ),
            Self::CoeditFull => {
                let limit = crate::coedit::MAX_EDITORS;
                s5_error(
                    StatusCode::CONFLICT,
                    "coedit_full",
                    format!(
                        "{limit} people are editing. You can read along; editing opens when \
                         someone stops."
                    ),
                    Some(serde_json::json!({ "limit": limit })),
                )
            }
            Self::CoeditActive => s5_error(
                StatusCode::CONFLICT,
                "coedit_active",
                "This workbook is edited together. Reload the page to continue.".into(),
                Some(serde_json::json!({})),
            ),
            Self::CoeditOff => s5_error(
                StatusCode::CONFLICT,
                "coedit_off",
                "Editing together is off. Reload the page to continue.".into(),
                Some(serde_json::json!({})),
            ),
            Self::NotImplemented => (
                StatusCode::NOT_IMPLEMENTED,
                Json(ErrorBody {
                    error: "not implemented yet".into(),
                    code: Some("not_implemented".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::Validation(v) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: format!("invalid input: {}", v.message),
                    code: Some(v.code().to_string()),
                    details: Some(serde_json::json!({ "field": v.field })),
                }),
            )
                .into_response(),
            Self::PreconditionRequired => (
                StatusCode::PRECONDITION_REQUIRED,
                Json(ErrorBody {
                    error: "If-Match with the workbook version is required".into(),
                    code: Some("precondition_required".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::VersionConflict {
                current_rev,
                applied,
            } => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "version conflict: the workbook changed since it was read".into(),
                    code: Some("version_conflict".into()),
                    details: Some(serde_json::json!({
                        "current_version": current_rev,
                        "applied": applied,
                    })),
                }),
            )
                .into_response(),
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(ErrorBody {
                    error: "request body is too large".into(),
                    code: Some("payload_too_large".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::TooManyLargeEdits(why) => s5_error(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_large_edits",
                match why {
                    NoPlace::Yours => {
                        "Your last large change is still being saved. Try again when it is done."
                    }
                    NoPlace::Server => {
                        "The server is saving other large changes. Try again in a moment."
                    }
                }
                .into(),
                None,
            ),
            Self::BodyTimeout => s5_error(
                StatusCode::REQUEST_TIMEOUT,
                "body_timeout",
                "This change took too long to arrive. Check your connection and try again.".into(),
                None,
            ),
            Self::NotTrashed => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "workbook is not in the trash; move it to trash first".into(),
                    code: Some("not_trashed".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::SourceForbidden { object } => (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: format!("you do not have read access to {object}"),
                    code: Some("source_forbidden".into()),
                    details: Some(serde_json::json!({ "object": object })),
                }),
            )
                .into_response(),
            Self::SourceMissing { message } => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: message,
                    code: Some("source_missing".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::InvalidSession => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: "the session token is not valid for this tab; open the tab again".into(),
                    code: Some("invalid_session".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::SessionForbidden => (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: "the session belongs to another user".into(),
                    code: Some("session_forbidden".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::SessionExpired => (
                StatusCode::GONE,
                Json(ErrorBody {
                    error: "the session has expired; open the tab again".into(),
                    code: Some("session_expired".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::Viz {
                code,
                message,
                fields,
            } => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: message,
                    code: Some(code.into()),
                    details: (!fields.is_empty()).then(|| serde_json::json!({ "fields": fields })),
                }),
            )
                .into_response(),
            Self::PivotUnavailable(gap) => {
                let (status, code) = match gap.forbidden() {
                    true => (StatusCode::FORBIDDEN, "source_forbidden"),
                    false => (StatusCode::CONFLICT, "pivot_unavailable"),
                };
                let details = serde_json::json!({
                    "pivot": { "id": gap.id, "state": gap.state, "code": gap.code }
                });
                (
                    status,
                    Json(ErrorBody {
                        error: gap.message,
                        code: Some(code.into()),
                        details: Some(details),
                    }),
                )
                    .into_response()
            }
            Self::VizUnsupportedEngine => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: VIZ_ENGINE_MESSAGE.into(),
                    code: Some("unsupported_engine".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::TooManyRuns => (
                StatusCode::TOO_MANY_REQUESTS,
                Json(ErrorBody {
                    error: "Too many pivots are calculating at once. Try again in a moment.".into(),
                    code: Some("too_many_runs".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::VizTimeout => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: VIZ_TIMEOUT_MESSAGE.into(),
                    code: Some("viz_timeout".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::VizTooHeavy(noun) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(ErrorBody {
                    error: viz_too_heavy(noun),
                    code: Some("viz_too_heavy".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::NotOwner => (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: "Only the owner of this workbook can change its schedule.".into(),
                    code: Some("not_owner".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::SchedulesBlocked => (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: "A workspace admin has turned off refresh schedules.".into(),
                    code: Some("schedules_blocked".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::ExportForbidden => (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: EXPORT_FORBIDDEN_MESSAGE.into(),
                    code: Some("export_forbidden".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::TooManyExports => (
                StatusCode::TOO_MANY_REQUESTS,
                Json(ErrorBody {
                    error: TOO_MANY_EXPORTS_MESSAGE.into(),
                    code: Some("too_many_exports".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::ExportGone => (
                StatusCode::GONE,
                Json(ErrorBody {
                    error: EXPORT_GONE_MESSAGE.into(),
                    code: Some("export_gone".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::ExportNotReady => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "This export is not finished yet.".into(),
                    code: Some("export_not_ready".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::ExportUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: "Downloads are not available on this server.".into(),
                    code: Some("export_unavailable".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::RefreshRunning => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "A refresh of this workbook is already running.".into(),
                    code: Some("refresh_running".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::EditLocked { holder, state } => {
                let error = match holder {
                    Some(name) => format!("{name} is editing this workbook."),
                    None => "You are editing this workbook in another tab.".into(),
                };
                s5_error(
                    StatusCode::CONFLICT,
                    "edit_locked",
                    error,
                    Some(serde_json::json!({ "state": state })),
                )
            }
            Self::EditLost { state } => s5_error(
                StatusCode::CONFLICT,
                "edit_lost",
                "You no longer have control of this workbook. Your unsent changes are kept in this tab.".into(),
                Some(serde_json::json!({ "state": state })),
            ),
            Self::TakeOverForbidden => s5_error(
                StatusCode::FORBIDDEN,
                "take_over_forbidden",
                "Only the workbook owner or an admin can take over.".into(),
                None,
            ),
            Self::TooManyEditRequests => s5_error(
                StatusCode::CONFLICT,
                "too_many_requests",
                "Too many people are asking to edit. Try again in a minute.".into(),
                None,
            ),
            Self::RequestClosed => s5_error(
                StatusCode::NOT_FOUND,
                "request_closed",
                "This request is no longer open.".into(),
                None,
            ),
            // Not shown (§9.4): the client falls back to polling.
            Self::TooManyStreams => s5_error(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_streams",
                "Too many live connections; refreshing by polling.".into(),
                None,
            ),
            Self::StreamNotReady => s5_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "stream_not_ready",
                "The live connection could not start in time; refreshing by polling.".into(),
                None,
            ),
            Self::PlaceMoved { layout_rev } => s5_error(
                StatusCode::CONFLICT,
                "place_moved",
                "The sheet changed while you were writing. Pick the cell again.".into(),
                Some(serde_json::json!({ "layout_rev": layout_rev })),
            ),
            Self::CommentGone => s5_error(
                StatusCode::NOT_FOUND,
                "comment_gone",
                "This comment was deleted, or you cannot see its row.".into(),
                None,
            ),
            Self::CommentForbidden => s5_error(
                StatusCode::FORBIDDEN,
                "comment_forbidden",
                "You cannot comment in this workbook.".into(),
                None,
            ),
            Self::CommentLimit { limit, thread } => {
                let error = if thread {
                    "This thread is full.".to_string()
                } else {
                    format!(
                        "This workbook has reached its limit of {} comment threads.",
                        thousands(limit)
                    )
                };
                s5_error(
                    StatusCode::CONFLICT,
                    "comment_limit",
                    error,
                    Some(serde_json::json!({ "limit": limit })),
                )
            }
            Self::CommentRate => s5_error(
                StatusCode::TOO_MANY_REQUESTS,
                "comment_rate",
                "Too many comments in a short time. Wait a minute.".into(),
                None,
            ),
            Self::MentionNoAccess => s5_error(
                StatusCode::BAD_REQUEST,
                "mention_no_access",
                "Someone you mentioned cannot open this workbook.".into(),
                None,
            ),
            Self::RowNotFound => s5_error(
                StatusCode::NOT_FOUND,
                "row_not_found",
                "This row was not found.".into(),
                None,
            ),
            Self::RowKeyNotUnique => s5_error(
                StatusCode::CONFLICT,
                "row_key_not_unique",
                "Several rows have the same key. Choose other key columns.".into(),
                None,
            ),
            Self::RowKeyMissing => s5_error(
                StatusCode::CONFLICT,
                "row_key_missing",
                "Choose the row key of this table first.".into(),
                None,
            ),
            Self::UnsupportedEngine => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: "count, summary and edge support Trino sources only".into(),
                    code: Some("unsupported_engine".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::WindowBuildTooLarge => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: "this sort or filter is too large for the query engine to index; \
                            narrow it with a filter or sort by a key column"
                        .into(),
                    code: Some("window_build_too_large".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::WindowBuildUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: "the row index for this tab could not be built; try again".into(),
                    code: Some("window_build_unavailable".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::InvalidOp { index, reason } => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: format!("op {index}: {reason}"),
                    code: Some("invalid_op".into()),
                    details: Some(serde_json::json!({ "index": index, "reason": reason })),
                }),
            )
                .into_response(),
            Self::InvalidOpField {
                index,
                field,
                reason,
            } => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: format!("op {index}: {reason}"),
                    code: Some("invalid_op".into()),
                    details: Some(
                        serde_json::json!({ "index": index, "field": field, "reason": reason }),
                    ),
                }),
            )
                .into_response(),
            Self::MergedCell { index, reason } => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: format!("op {index}: {reason}"),
                    code: Some("merged_cell".into()),
                    details: Some(serde_json::json!({ "index": index, "reason": reason })),
                }),
            )
                .into_response(),
            Self::ObjectOverlap {
                index,
                object,
                reason,
            } => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: reason.clone(),
                    code: Some("object_overlap".into()),
                    details: Some(
                        serde_json::json!({ "index": index, "object": object, "reason": reason }),
                    ),
                }),
            )
                .into_response(),
            Self::DocSchema => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "Objects are not enabled on this server yet".into(),
                    code: Some("doc_schema".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::SheetTooLarge { limit, would } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(ErrorBody {
                    error: format!(
                        "This workbook can hold {} filled cells; this change would make {}",
                        thousands(limit),
                        thousands(would)
                    ),
                    code: Some("sheet_too_large".into()),
                    details: Some(
                        serde_json::json!({ "kind": "filled", "limit": limit, "would": would }),
                    ),
                }),
            )
                .into_response(),
            Self::TooManyCellsTouched { limit, would } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(ErrorBody {
                    error: format!(
                        "One change can touch {} cells; this one touches {}",
                        thousands(limit),
                        thousands(would)
                    ),
                    code: Some("sheet_too_large".into()),
                    details: Some(
                        serde_json::json!({ "kind": "touched", "limit": limit, "would": would }),
                    ),
                }),
            )
                .into_response(),
            Self::PasteBlocked { index } => (
                StatusCode::FORBIDDEN,
                Json(ErrorBody {
                    error: PASTE_BLOCKED_MESSAGE.into(),
                    code: Some("paste_blocked".into()),
                    details: Some(serde_json::json!({ "index": index })),
                }),
            )
                .into_response(),
            Self::SheetEvalTimeout => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: "This workbook took too long to calculate".into(),
                    code: Some("sheet_eval_timeout".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::NotEnabled => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ErrorBody {
                    error: "sheets are not enabled for this workspace".into(),
                    code: Some(settings::NOT_ENABLED.into()),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

/// An S5 error body (§9.4): fixed sentence, code, optional extra fields.
fn s5_error(
    status: StatusCode,
    code: &str,
    error: String,
    details: Option<serde_json::Value>,
) -> Response {
    (
        status,
        Json(ErrorBody {
            error,
            code: Some(code.into()),
            details,
        }),
    )
        .into_response()
}

/// The `paste_blocked` message (S2 plan B9).
pub const PASTE_BLOCKED_MESSAGE: &str = "Your admin does not allow pasting data-tab values into \
sheet tabs; use SUMIFS or XLOOKUP instead";

/// `213400` → `213,400` for messages.
pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(crate) type SheetsResult<T> = Result<T, ApiError<SheetsHttpError>>;

#[derive(Deserialize)]
pub(crate) struct ListQuery {
    q: Option<String>,
    folder_id: Option<Uuid>,
    #[serde(default)]
    trash: bool,
}

/// A workbook as a client gets it.
fn sent(mut wb: Workbook) -> Workbook {
    doc::without_table_rules(&mut wb.doc);
    wb
}

pub(crate) fn etag(version: i64) -> HeaderValue {
    HeaderValue::from_str(&format!("\"{version}\"")).expect("digits and quotes are a valid header")
}

/// `If-Match`: a quoted (`"n"`) or bare (`n`) version of ASCII digits. Absent → 428; anything
/// else (an unbalanced quote, a sign) → 400.
pub(crate) fn if_match(headers: &HeaderMap) -> SheetsResult<i64> {
    let Some(raw) = headers.get("if-match") else {
        return Err(domain(SheetsHttpError::PreconditionRequired));
    };
    let bad = || {
        domain(SheetsHttpError::Validation(ValidationError::new(
            "If-Match",
            "If-Match must be a workbook version, e.g. \"3\"",
        )))
    };
    let s = raw.to_str().map_err(|_| bad())?.trim();
    // A gzipping proxy (nginx) weakens our `"n"` to `W/"n"` and the browser echoes it back. The
    // tag is the revision number, so the weak comparison is the same comparison. `"n"` needs
    // exactly one quote on each side, a weak tag must be quoted, and only ASCII digits count:
    // `i64::parse` alone would take `+7` and `-7`.
    fn quoted(t: &str) -> Option<&str> {
        t.strip_prefix('"')?.strip_suffix('"')
    }
    let digits = match s.strip_prefix("W/") {
        Some(weak) => quoted(weak),
        None => quoted(s).or(Some(s)),
    };
    digits
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|d| d.parse::<i64>().ok())
        .ok_or_else(bad)
}

pub(crate) fn read_json(body: Result<Json<Value>, JsonRejection>) -> SheetsResult<Value> {
    match body {
        Ok(Json(v)) => Ok(v),
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            Err(domain(SheetsHttpError::PayloadTooLarge))
        }
        Err(e) => Err(domain(SheetsHttpError::Validation(ValidationError::new(
            "body",
            e.body_text(),
        )))),
    }
}

/// `offset` and `limit` must be non-negative integers that fit their types.
/// Checked before serde so a bad value names its field, not `body`.
fn window_bounds_fit(raw: &Value) -> Result<(), ValidationError> {
    for (field, max) in [("offset", u64::MAX), ("limit", u64::from(u32::MAX))] {
        if let Some(v) = raw.get(field) {
            if !v.as_u64().is_some_and(|n| n <= max) {
                return Err(ValidationError::new(
                    field,
                    format!("{field} must be a non-negative integer no larger than {max}"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_name(raw: &str) -> Result<String, ValidationError> {
    let name = raw.trim();
    let len = name.chars().count();
    if len == 0 {
        return Err(ValidationError::new("name", "name must not be empty"));
    }
    if len > 200 {
        return Err(ValidationError::new(
            "name",
            "name must be at most 200 characters",
        ));
    }
    Ok(name.to_string())
}

fn required_name(body: &Value) -> Result<String, ValidationError> {
    let raw = body
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| ValidationError::new("name", "name is required"))?;
    validate_name(raw)
}

fn optional_name(body: &Value) -> Result<Option<String>, ValidationError> {
    match body.get("name") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => validate_name(s).map(Some),
        Some(_) => Err(ValidationError::new("name", "name must be a string")),
    }
}

fn parse_folder_id(body: &Value) -> Result<Option<Uuid>, ValidationError> {
    match body.get("folder_id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Uuid::parse_str(s)
            .map(Some)
            .map_err(|_| ValidationError::new("folder_id", "folder_id must be a uuid")),
        Some(_) => Err(ValidationError::new(
            "folder_id",
            "folder_id must be a uuid",
        )),
    }
}

fn parse_doc(body: &Value, limits: &doc::Limits) -> Result<WorkbookDoc, ValidationError> {
    let value = body
        .get("doc")
        .cloned()
        .ok_or_else(|| ValidationError::new("doc", "doc is required"))?;
    doc::parse_with(value, limits)
}

pub(crate) fn object_ref_for(ctx: &WorkspaceContext, wb: &Workbook) -> ObjectRef {
    ObjectRef {
        kind: "sheet".into(),
        id: wb.id,
        folder_id: wb.folder_id,
        workspace_id: ctx.workspace_id,
    }
}

/// Upgrade `doc` to schema 2 when the rollout switch says so (`sheets.doc_schema = 2`).
pub(crate) fn at_schema(st: &SheetsApiState, doc: &mut crate::WorkbookDoc) {
    if st.sheets.objects_enabled() {
        *doc = doc::upgrade(std::mem::replace(
            doc,
            crate::WorkbookDoc {
                schema: 0,
                tabs: Vec::new(),
                active_tab: String::new(),
            },
        ));
    }
}

/// Whether object ops (tables, pivots and charts as objects) may touch `doc`: a document that is
/// already schema 2 keeps them whatever the switch says, so going back to `sheets.doc_schema = 1`
/// never freezes tables that exist; a schema-1 document gets them only at switch 2.
pub(crate) fn objects_allowed(st: &SheetsApiState, doc: &crate::WorkbookDoc) -> bool {
    doc.schema == 2 || st.sheets.objects_enabled()
}

/// A save may not change a document's schema while the switch is at 1: a schema-2 body over a
/// schema-1 document would start the objects the switch holds back, and a schema-1 body over a
/// schema-2 document would silently drop its objects. `stored` is `None` on create. At switch 2
/// both sides are upgraded before they get here, so nothing is refused.
fn check_schema_kept(
    st: &SheetsApiState,
    stored: Option<&crate::WorkbookDoc>,
    incoming: &crate::WorkbookDoc,
) -> SheetsResult<()> {
    if st.sheets.objects_enabled() || incoming.schema == stored.map_or(1, |d| d.schema) {
        return Ok(());
    }
    Err(domain(SheetsHttpError::DocSchema))
}

impl SheetsApiState {
    /// A stored version in the schema the rollout switch asks for (a schema-1 version is
    /// upgraded at switch 2; a stored schema-2 version stays readable at switch 1).
    pub async fn session_version(
        &self,
        ws: egret_core::WorkspaceId,
        wb: Uuid,
        ver: i64,
    ) -> SheetsResult<Option<crate::WorkbookDoc>> {
        let Some(mut doc) = store::get_version(&self.db, ws, wb, ver).await? else {
            return Ok(None);
        };
        at_schema(self, &mut doc);
        Ok(Some(doc))
    }
}

pub(crate) async fn resolve(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> SheetsResult<(ObjectRef, Workbook)> {
    let mut wb = store::get(&st.db, ctx.workspace_id, id)
        .await?
        .ok_or_else(|| Error::NotFound("sheet".into()))?;
    at_schema(st, &mut wb.doc);
    let obj = object_ref_for(ctx, &wb);
    Ok((obj, wb))
}

pub(crate) async fn object_allowed(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    action: &str,
    obj: ObjectRef,
) -> SheetsResult<bool> {
    match require_object(&*st.pdp, ctx, action, obj).await {
        Ok(()) => Ok(true),
        Err(Error::Forbidden) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The trash bin shows a workbook only to its creator or to a caller with
/// `sheet:manage` on it: the same rule as restore and permanent delete, so a
/// reader never learns another user's trashed names or ids.
async fn manageable_only(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    items: Vec<WorkbookSummary>,
) -> SheetsResult<Vec<WorkbookSummary>> {
    let mut out = Vec::with_capacity(items.len());
    for row in items {
        let obj = ObjectRef {
            kind: "sheet".into(),
            id: row.id,
            folder_id: row.folder_id,
            workspace_id: ctx.workspace_id,
        };
        if row.created_by == ctx.principal.user_id.0
            || object_allowed(st, ctx, PERM_MANAGE, obj).await?
        {
            out.push(row);
        }
    }
    Ok(out)
}

async fn reads_workspace(st: &SheetsApiState, ctx: &WorkspaceContext) -> SheetsResult<bool> {
    match require(&*st.pdp, ctx, PERM_READ).await {
        Ok(()) => Ok(true),
        Err(Error::Forbidden) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

async fn check_folder(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    folder_id: Uuid,
) -> SheetsResult<()> {
    let row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT workspace_id, entity_type FROM analytics.folders WHERE id = $1")
            .bind(folder_id)
            .fetch_optional(&st.db.pool)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
    match row {
        Some((ws, kind)) if ws == ctx.workspace_id.0 && kind == "sheet" => Ok(()),
        _ => Err(Error::NotFound("folder".into()).into()),
    }
}

/// Whether the caller may write in a folder (a folder share or the workspace role cascades).
async fn may_write_folder(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    folder_id: Uuid,
) -> SheetsResult<bool> {
    let obj = ObjectRef {
        kind: "folder".into(),
        id: folder_id,
        folder_id: None,
        workspace_id: ctx.workspace_id,
    };
    object_allowed(st, ctx, PERM_WRITE, obj).await
}

async fn require_owner_or_manage(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
) -> SheetsResult<()> {
    if wb.created_by == ctx.principal.user_id.0 {
        return Ok(());
    }
    require_object(&*st.pdp, ctx, PERM_MANAGE, object_ref_for(ctx, wb)).await?;
    Ok(())
}

/// [`require_owner_or_manage`] as a yes or no (S5 `can.take_over`).
pub(crate) async fn owner_or_manage(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
) -> SheetsResult<bool> {
    match require_owner_or_manage(st, ctx, wb).await {
        Ok(()) => Ok(true),
        Err(ApiError::Auth(Error::Forbidden)) => Ok(false),
        Err(e) => Err(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets",
    summary = "List workbooks",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("q" = Option<String>, Query, description = "Name search"),
        ("folder_id" = Option<Uuid>, Query, description = "Restrict to a folder"),
        ("trash" = Option<bool>, Query, description = "List the trash bin instead of live workbooks when true; the bin holds only workbooks the caller created or has `sheet:manage` on"),
    ),
    responses(
        (status = 200, description = "Workbooks the caller can read", body = WorkbookList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing sheet:read", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_workbooks(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ListQuery>,
) -> SheetsResult<Json<WorkbookList>> {
    let items = if reads_workspace(&st, &ctx).await? {
        store::list(
            &st.db,
            ctx.workspace_id,
            ctx.principal.user_id,
            q.folder_id,
            q.q.as_deref(),
            q.trash,
        )
        .await?
    } else {
        let candidates = store::list_candidates_for_guest(
            &st.db,
            ctx.workspace_id,
            ctx.principal.user_id,
            q.folder_id,
            q.q.as_deref(),
            q.trash,
        )
        .await?;
        let mut shared = Vec::new();
        for row in candidates {
            let obj = ObjectRef {
                kind: "sheet".into(),
                id: row.id,
                folder_id: row.folder_id,
                workspace_id: ctx.workspace_id,
            };
            if object_allowed(&st, &ctx, PERM_READ, obj).await? {
                shared.push(row);
            }
        }
        if shared.is_empty() && !q.trash {
            return Err(Error::Forbidden.into());
        }
        shared
    };
    let items = if q.trash {
        manageable_only(&st, &ctx, items).await?
    } else {
        items
    };
    Ok(Json(WorkbookList { items }))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets",
    summary = "Create a workbook",
    tag = "sheets",
    params(("ws" = String, Path, description = "Workspace id or slug")),
    request_body = WorkbookCreate,
    responses(
        (status = 201, description = "Workbook created", body = Workbook),
        (status = 400, description = "Invalid name or workbook document", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing sheet:write; `source_forbidden` (the document names a source the caller may not read; nothing is stored and no column name or count is sent), or SQL without `query:run`; a folder the caller may not write to: `code: folder_write_required`", body = ErrorBody),
        (status = 404, description = "Folder not in this workspace", body = ErrorBody),
        (status = 409, description = "`doc_schema`: a schema-2 document while the server keeps documents at schema 1", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn create_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<Workbook>)> {
    require(&*st.pdp, &ctx, PERM_WRITE).await?;
    let raw = read_json(body)?;
    let name = required_name(&raw)?;
    let folder_id = parse_folder_id(&raw)?;
    let mut doc = parse_doc(&raw, &limits.doc_limits())?;
    at_schema(&st, &mut doc);
    check_schema_kept(&st, None, &doc)?;
    source::require_sql_authoring(&*st.pdp, &ctx, &doc, None).await?;
    if let Some(fid) = folder_id {
        check_folder(&st, &ctx, fid).await?;
        if !may_write_folder(&st, &ctx, fid).await? {
            return Err(Error::FolderWriteRequired.into());
        }
    }
    // A6: every source of a new document must be readable by its creator.
    probe_sources(&st, &ctx, &doc).await?;
    let wb = store::create(
        &st.db,
        ctx.workspace_id,
        ctx.principal.user_id,
        &name,
        folder_id,
        &doc,
    )
    .await?;
    audit::emit(
        &st.audit,
        &ctx,
        audit::CREATE,
        wb.id,
        wb.version,
        Value::Null,
    );
    Ok((StatusCode::CREATED, Json(sent(wb))))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Get a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Workbook with its current document and version", body = Workbook,
         headers(("ETag" = String, description = "Quoted workbook rev (concurrency token, not the history version), e.g. \"3\""))),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Response> {
    let (obj, mut wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj.clone()).await?;
    // The last refresh run, for the banner (S4 spec §4.5); `null` in `on_open` mode.
    wb.refresh_status = crate::refresh::policy::load_policy(&st.db.pool, wb.id)
        .await?
        .and_then(|p| p.status);
    // Why a tab failed is for people who can write the workbook (spec §4.5).
    if !object_allowed(&st, &ctx, PERM_WRITE, obj).await? {
        wb.refresh_status = wb
            .refresh_status
            .take()
            .map(crate::refresh::policy::without_reasons);
    }
    Ok(([(ETAG, etag(wb.rev))], Json(sent(wb))).into_response())
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Update a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("If-Match" = String, Header, description = "The workbook rev from the last ETag, quoted or bare"),
        ("X-Egret-Sheet-Lease" = Option<Uuid>, Header, description = "S5: the `lease_id` of this tab's edit lease, when it holds one. Malformed: `400 invalid_input`"),
        ("X-Egret-Sheet-Write" = Option<Uuid>, Header, description = "S5: an id the client makes up per write, to tell a repeated write from a new one. Malformed: `400 invalid_input`"),
    ),
    request_body = WorkbookUpdate,
    responses(
        (status = 200, description = "Saved as a new version", body = Workbook,
         headers(("ETag" = String, description = "Quoted new workbook rev"))),
        (status = 400, description = "Invalid name or workbook document. Over a lowered `sheets.max_calc_columns`, a data tab may keep its calculated columns (same count and formulas, e.g. a rename) or reduce them; adding one or changing a formula is refused as `tabs[i].calculated`. A new sheet tab copying stored content that uses a row past `sheets.max_sheet_rows` is refused as `tabs[i].content`. A chart with `fill_sheet`: `A chart that fills its sheet must be alone on it`, `A chart that fills its sheet needs an empty sheet` (no typed cells), as `tabs[i].objects[j].fill_sheet`; `home` without it as `….home`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 409, description = "Stale version (`version_conflict` (`details.current_version`; `details.applied`: true when this request's `X-Egret-Sheet-Write` was the last accepted write and it was yours, so a retry can stop)); `object_overlap` (one body for every cause: `details {index, object, reason}`, `object` null when filled cells or merged cells are the cause, message equal to `reason`): an op or object would cut across a table or pivot, a merge, or filled cells; nothing is stored; `doc_schema`: while the server keeps documents at schema 1, a body whose schema differs from the stored document's (a schema-1 body would drop its objects, a schema-2 body would start them); `edit_locked`: someone else is editing this workbook (`details.state`); `edit_lost`: this tab no longer holds the lease (`details.state`); `coedit_active`: this workbook is edited together, where a save may change its name only (not answered yet)", body = ErrorBody,
         examples(
            ("coedit_active" = (summary = "Edited together: save changes as ops", value = json!({
                "error": "This workbook is edited together. Reload the page to continue.",
                "code": "coedit_active", "details": {} }))),
         )),
        (status = 413, description = "Request body over the sheets body limit (`payload_too_large`); the sheet tabs would hold more filled cells than the workbook limit (`sheet_too_large`, `details.kind: filled`, `limit`, `would`); over a lowered `sheets.max_cells`, a save that does not add filled cells (a rename) still passes", body = ErrorBody),
        (status = 428, description = "If-Match is missing", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn update_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Extension(limits): Extension<settings::SheetsSettings>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Response> {
    let (obj, stored) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    let expected = if_match(&headers)?;
    let guard = write_guard(&ctx, &headers)?;
    let raw = read_json(body)?;
    let name = optional_name(&raw)?;
    // Calculated columns are checked against the stored document (S2 QA S4): a lowered
    // `sheets.max_calc_columns` blocks only saves that add one or rewrite a formula while over.
    let relaxed = doc::Limits {
        max_calc_columns: usize::MAX,
        ..limits.doc_limits()
    };
    let mut doc = parse_doc(&raw, &relaxed)?;
    at_schema(&st, &mut doc);
    check_schema_kept(&st, Some(&stored.doc), &doc)?;
    // In co-edit mode a document save changes nothing but the name: every other change has an
    // op. The active tab is local to each browser (C9).
    let coedit = crate::coedit::mode_of(&st, ctx.workspace_id).await?
        == crate::collab::dto::EditMode::Coedit;
    if coedit {
        let mut same = doc == stored.doc;
        if !same {
            let mut with_old_active = doc.clone();
            with_old_active.active_tab = stored.doc.active_tab.clone();
            same = with_old_active == stored.doc;
        }
        if !same {
            return Err(domain(SheetsHttpError::CoeditActive));
        }
        doc.active_tab = stored.doc.active_tab.clone();
    }
    // G7b: a table's rules are for people who can read its source, as in the ops route.
    let mut forget = Vec::new();
    for o in doc.tabs.iter().flat_map(|t| &t.objects) {
        use crate::routes_cells::{loses_rules, reads_source, table_source};
        let SheetObject::Table {
            id, cond_formats, ..
        } = o
        else {
            continue;
        };
        if loses_rules(&st, &ctx, &stored.doc, o).await {
            forget.push(id.clone());
        } else if !cond_formats.is_empty() {
            if let Some(source) = table_source(&stored.doc, id) {
                reads_source(&st, &ctx, source).await?;
            }
        }
    }
    doc::keep_table_rules(&mut doc, &stored.doc, &forget);
    doc::check_calc_columns(&doc, Some(&stored.doc), limits.max_calc_columns)?;
    source::require_sql_authoring(&*st.pdp, &ctx, &doc, Some(&stored.doc)).await?;
    // A6: a table over a source new to the document needs a caller who can read it.
    for spec in source::new_table_sources(&doc, Some(&stored.doc)) {
        probe_source(&st, &ctx, spec, false).await?;
    }
    let outcome = store::update_doc(
        &st.db,
        ctx.workspace_id,
        id,
        &guard,
        name.as_deref(),
        &doc,
        expected,
        st.sheets.limits.max_filled_cells.min(limits.max_cells),
        limits.max_sheet_rows.min(crate::sheet::content::MAX_ROWS),
        coedit,
    )
    .await?;
    match outcome {
        store::UpdateOutcome::Updated(wb) => {
            audit::emit(
                &st.audit,
                &ctx,
                audit::UPDATE,
                wb.id,
                wb.version,
                Value::Null,
            );
            Ok(([(ETAG, etag(wb.rev))], Json(sent(wb))).into_response())
        }
        store::UpdateOutcome::NotFound => Err(Error::NotFound("sheet".into()).into()),
        store::UpdateOutcome::VersionConflict {
            current_rev,
            applied,
        } => Err(domain(SheetsHttpError::VersionConflict {
            current_rev,
            applied,
        })),
        store::UpdateOutcome::CoeditOff => Err(domain(SheetsHttpError::CoeditOff)),
        store::UpdateOutcome::CoeditFull => Err(domain(SheetsHttpError::CoeditFull)),
        store::UpdateOutcome::Locked(row) => Err(lease_refused(&st, &ctx, id, row, false).await),
        store::UpdateOutcome::Lost(row) => Err(lease_refused(&st, &ctx, id, row, true).await),
        store::UpdateOutcome::SheetTooLarge { limit, would } => {
            Err(domain(SheetsHttpError::SheetTooLarge { limit, would }))
        }
        store::UpdateOutcome::Invalid(e) => Err(domain(SheetsHttpError::Validation(e))),
        store::UpdateOutcome::ObjectOverlap { index, message } => {
            Err(domain(SheetsHttpError::ObjectOverlap {
                index,
                object: None,
                reason: message,
            }))
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/duplicate",
    summary = "Duplicate a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook to copy"),
    ),
    request_body = WorkbookDuplicate,
    responses(
        (status = 201, description = "Copy owned by the caller; shares are not copied", body = Workbook),
        (status = 400, description = "Invalid name; `invalid_input`: the source document is over a workspace limit lowered since it was saved; `details.field` names it (`tabs`, `tabs[i].calculated` for `sheets.max_calc_columns`, `tabs[i].content` for a sheet tab using a row past `sheets.max_sheet_rows`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook, or missing sheet:write", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 413, description = "`sheet_too_large` (`details.kind: filled`, `limit`, `would`): the sheet tabs would hold more filled cells than the workspace's `sheets.max_cells`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn duplicate_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<WorkbookDuplicate>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<Workbook>)> {
    let (obj, source) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    require(&*st.pdp, &ctx, PERM_WRITE).await?;
    let body = body.map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            return domain(SheetsHttpError::PayloadTooLarge);
        }
        domain(SheetsHttpError::Validation(ValidationError::new(
            "body",
            e.body_text(),
        )))
    })?;
    let name = validate_name(&body.0.name)?;
    source::require_sql_authoring(&*st.pdp, &ctx, &source.doc, None).await?;
    // Same folder rule as create (existence, workspace, kind); the copy keeps the folder
    // only when the caller may write there.
    let folder_id = match source.folder_id {
        Some(fid) => {
            check_folder(&st, &ctx, fid).await?;
            if may_write_folder(&st, &ctx, fid).await? {
                Some(fid)
            } else {
                None
            }
        }
        None => None,
    };
    let caps = doc_caps(&st, &limits);
    let copy = match store::duplicate(
        &st.db,
        ctx.workspace_id,
        ctx.principal.user_id,
        id,
        &name,
        folder_id,
        &caps,
    )
    .await?
    {
        store::DuplicateOutcome::Created(wb) => wb,
        store::DuplicateOutcome::NotFound => return Err(Error::NotFound("sheet".into()).into()),
        store::DuplicateOutcome::Refused(breach) => return Err(limit_breach(breach)),
    };
    audit::emit(
        &st.audit,
        &ctx,
        audit::DUPLICATE,
        copy.id,
        copy.version,
        json!({ "from": source.id }),
    );
    Ok((StatusCode::CREATED, Json(sent(copy))))
}

#[utoipa::path(
    patch,
    path = "/api/v1/ws/{ws}/sheets/{id}/folder",
    summary = "Move a workbook to a folder",
    description = "Moves the workbook into a sheet folder of this workspace, or back to Uncategorized with `folder_id: null`. Changes no document, history version, rev or edit lease.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = WorkbookSetFolder,
    responses(
        (status = 200, description = "Workbook moved to folder", body = Ack),
        (status = 400, description = "`invalid_input`: `folder_id` is not a UUID", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage; a folder the caller may not write to: `code: folder_write_required`", body = ErrorBody),
        (status = 404, description = "No such workbook, or the folder is not a sheet folder of this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn set_folder(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<Ack>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    require_owner_or_manage(&st, &ctx, &wb).await?;
    let raw = read_json(body)?;
    let folder_id = parse_folder_id(&raw)?;
    if let Some(fid) = folder_id {
        check_folder(&st, &ctx, fid).await?;
        if !may_write_folder(&st, &ctx, fid).await? {
            return Err(Error::FolderWriteRequired.into());
        }
    }
    let old_folder_id = wb.folder_id;
    if !store::set_folder(&st.db, ctx.workspace_id, id, folder_id).await? {
        return Err(Error::NotFound("sheet".into()).into());
    }
    audit::emit(
        &st.audit,
        &ctx,
        audit::FOLDER,
        wb.id,
        wb.version,
        json!({ "folder_id": folder_id, "old_folder_id": old_folder_id }),
    );
    Ok(Json(Ack::ok()))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/bookmark",
    summary = "Bookmark a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Workbook bookmarked for the caller", body = Ack),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn bookmark_add(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<Ack>> {
    let (obj, _) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    store::add_bookmark(&st.db, ctx.principal.user_id, id).await?;
    Ok(Json(Ack::ok()))
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/bookmark",
    summary = "Remove a workbook bookmark",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Workbook bookmark removed for the caller", body = Ack),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn bookmark_remove(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<Ack>> {
    let (obj, _) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    store::remove_bookmark(&st.db, ctx.principal.user_id, id).await?;
    Ok(Json(Ack::ok()))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/settings",
    summary = "Read the workspace's Egret Sheets limits",
    description = "The effective limits (defaults where the workspace set none). The grid reads `copy_max_cells` here.",
    tag = "sheets",
    params(("ws" = String, Path, description = "Workspace id or slug")),
    responses(
        (status = 200, description = "Effective limits", body = SheetsSettingsResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing sheet:read", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_settings(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
) -> SheetsResult<Json<SheetsSettingsResponse>> {
    require(&*st.pdp, &ctx, PERM_READ).await?;
    let current = settings::load(&st.db, ctx.workspace_id).await?;
    Ok(Json(settings_response(&current)))
}

/// The workspace limits a duplicate or a restore re-checks.
fn doc_caps(st: &SheetsApiState, limits: &settings::SheetsSettings) -> store::DocCaps {
    store::DocCaps {
        doc: limits.doc_limits(),
        max_filled_cells: st.sheets.limits.max_filled_cells.min(limits.max_cells),
        max_sheet_rows: limits.max_sheet_rows.min(crate::sheet::content::MAX_ROWS),
    }
}

fn limit_breach(breach: store::LimitBreach) -> ApiError<SheetsHttpError> {
    match breach {
        store::LimitBreach::SheetTooLarge { limit, would } => {
            domain(SheetsHttpError::SheetTooLarge { limit, would })
        }
        store::LimitBreach::Invalid(e) => domain(SheetsHttpError::Validation(e)),
    }
}

fn settings_response(s: &settings::SheetsSettings) -> SheetsSettingsResponse {
    SheetsSettingsResponse {
        max_tabs: s.max_tabs as u32,
        window_max_rows: s.window_max_rows,
        copy_max_cells: s.copy_max_cells,
        max_cells: s.max_cells,
        max_calc_columns: s.max_calc_columns as u32,
        max_sheet_rows: s.max_sheet_rows,
        viz_max_rows: s.viz_max_rows,
        paste_from_data: match s.paste_from_data {
            settings::PasteFromData::Allow => crate::dto::PasteFromDataMode::Allow,
            settings::PasteFromData::Block => crate::dto::PasteFromDataMode::Block,
        },
        import_max_mb: s.import_max_mb,
        export_max_rows: s.export_max_rows,
        refresh_schedules: match s.refresh_schedules {
            settings::RefreshSchedules::Allow => crate::dto::RefreshSchedulesMode::Allow,
            settings::RefreshSchedules::Block => crate::dto::RefreshSchedulesMode::Block,
        },
        coedit: s.coedit,
    }
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/settings",
    summary = "Change the workspace's Egret Sheets limits",
    description = "Workspace admin only. Absent fields are unchanged; one invalid field refuses the whole request.",
    tag = "sheets",
    params(("ws" = String, Path, description = "Workspace id or slug")),
    request_body = SheetsSettingsUpdate,
    responses(
        (status = 200, description = "Effective limits after the change", body = SheetsSettingsResponse),
        (status = 400, description = "Unknown field or value out of range; `details.field` names it", body = ErrorBody,
         examples(
            ("coedit_not_available" = (summary = "`coedit: on` before the server can do it", value = json!({
                "error": "invalid input: \"on\" is not available yet",
                "code": "invalid_input", "details": { "field": "coedit" } }))),
            ("coedit_needs_schema_2" = (summary = "`coedit: on` while documents stay at schema 1", value = json!({
                "error": "invalid input: Editing together needs document schema 2 (sheets.doc_schema)",
                "code": "invalid_input", "details": { "field": "coedit" } }))),
         )),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not a workspace admin", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn put_settings(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(before): Extension<settings::SheetsSettings>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<SheetsSettingsResponse>> {
    require(&*st.pdp, &ctx, PERM_WS_ADMIN).await?;
    let raw = read_json(body)?;
    let Value::Object(map) = raw else {
        return Err(ValidationError::new("body", "body must be a JSON object").into());
    };
    if map.get("coedit").and_then(Value::as_str) == Some(settings::COEDIT_ON) {
        crate::coedit::can_turn_on(&st.sheets)?;
    }
    let updates: Vec<(String, Value)> = map.into_iter().collect();
    let after = settings::set(&st.db, ctx.workspace_id, &updates)
        .await
        .map_err(|e| match e {
            settings::SetError::Invalid(v) => ApiError::from(v),
            settings::SetError::Db(e) => ApiError::from(e),
        })?;
    // A PUT that leaves the effective limits as they were is a 200 without an
    // audit event: nothing changed.
    if before != after {
        audit::emit_settings(
            &st.audit,
            &ctx,
            json!(settings_response(&before)),
            json!(settings_response(&after)),
        );
    }
    Ok(Json(settings_response(&after)))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/trash",
    summary = "Move a workbook to trash",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 204, description = "Workbook moved to the trash"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn trash_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<StatusCode> {
    let (_obj, wb) = resolve(&st, &ctx, id).await?;
    require_owner_or_manage(&st, &ctx, &wb).await?;
    if !store::set_trashed(&st.db, ctx.workspace_id, id, true).await? {
        return Err(Error::NotFound("sheet".into()).into());
    }
    audit::emit(
        &st.audit,
        &ctx,
        audit::TRASH,
        wb.id,
        wb.version,
        Value::Null,
    );
    if let Err(e) = crate::refresh::schedule::on_trash_change(
        &st,
        ctx.workspace_id.0,
        id,
        true,
        ctx.principal.user_id.0,
    )
    .await
    {
        tracing::warn!(workbook = %id, "refresh flow not updated: {e}");
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/restore",
    summary = "Restore a workbook from trash",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 204, description = "Workbook restored from the trash"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn restore_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<StatusCode> {
    let (_obj, wb) = resolve(&st, &ctx, id).await?;
    require_owner_or_manage(&st, &ctx, &wb).await?;
    if !store::set_trashed(&st.db, ctx.workspace_id, id, false).await? {
        return Err(Error::NotFound("sheet".into()).into());
    }
    audit::emit(
        &st.audit,
        &ctx,
        audit::RESTORE,
        wb.id,
        wb.version,
        Value::Null,
    );
    if let Err(e) = crate::refresh::schedule::on_trash_change(
        &st,
        ctx.workspace_id.0,
        id,
        false,
        ctx.principal.user_id.0,
    )
    .await
    {
        tracing::warn!(workbook = %id, "refresh flow not updated: {e}");
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Delete a workbook permanently",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 204, description = "Workbook permanently deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 409, description = "Workbook is not in the trash", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<StatusCode> {
    let (_obj, wb) = resolve(&st, &ctx, id).await?;
    require_owner_or_manage(&st, &ctx, &wb).await?;
    match store::delete(&st.db, ctx.workspace_id, id).await? {
        store::DeleteOutcome::Deleted => {
            audit::emit(
                &st.audit,
                &ctx,
                audit::DELETE,
                wb.id,
                wb.version,
                Value::Null,
            );
            if let Err(e) = crate::refresh::schedule::on_delete(&st, ctx.workspace_id.0, id).await {
                tracing::warn!(workbook = %id, "refresh flow not removed: {e}");
            }
            Ok(StatusCode::NO_CONTENT)
        }
        store::DeleteOutcome::NotTrashed => Err(domain(SheetsHttpError::NotTrashed)),
        store::DeleteOutcome::NotFound => Err(Error::NotFound("sheet".into()).into()),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/versions",
    summary = "List workbook versions",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Saved versions, newest first", body = VersionsResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_versions(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<VersionsResponse>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    let items = store::list_versions(&st.db, ctx.workspace_id, wb.id).await?;
    Ok(Json(VersionsResponse { items }))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/versions/{v}",
    summary = "Get a workbook version",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("v" = i64, Path, description = "Version number"),
    ),
    responses(
        (status = 200, description = "The version with its document", body = VersionDetail),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or version", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_version(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, v)): Path<(String, Uuid, i64)>,
) -> SheetsResult<Json<VersionDetail>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    let mut doc = store::get_version(&st.db, ctx.workspace_id, wb.id, v)
        .await?
        .ok_or_else(|| Error::NotFound("version".into()))?;
    at_schema(&st, &mut doc);
    doc::without_table_rules(&mut doc);
    Ok(Json(VersionDetail { version: v, doc }))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/versions/{v}/restore",
    summary = "Restore a workbook version",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("v" = i64, Path, description = "Version to restore as a new version"),
        ("If-Match" = Option<String>, Header, description = "S5: the workbook rev from the last ETag; optional, always sent by the Egret frontend"),
        ("X-Egret-Sheet-Lease" = Option<Uuid>, Header, description = "S5: the `lease_id` of this tab's edit lease, when it holds one. Malformed: `400 invalid_input`"),
        ("X-Egret-Sheet-Write" = Option<Uuid>, Header, description = "S5: an id the client makes up per write, to tell a repeated write from a new one. Malformed: `400 invalid_input`"),
    ),
    responses(
        (status = 200, description = "Restored as a new version labelled \"Restored from v{v}\"", body = Workbook,
         headers(("ETag" = String, description = "Quoted new workbook rev"))),
        (status = 400, description = "`invalid_input`: the restored document is over a workspace limit lowered since it was saved; `details.field` names it (`tabs`, `tabs[i].calculated` for `sheets.max_calc_columns`, `tabs[i].content` for a sheet tab using a row past `sheets.max_sheet_rows`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook, or `forbidden`: the version holds a SQL source the current document does not, and you lack `query:run`", body = ErrorBody),
        (status = 404, description = "No such workbook or version", body = ErrorBody),
        (status = 409, description = "S5: `edit_locked`: someone else is editing this workbook (`details.state`); `edit_lost`: this tab no longer holds the lease (`details.state`); `version_conflict` when `If-Match` is stale, or when the workbook was saved while the restore was checked (nothing was restored, read it again and retry) (`details.current_version`; `details.applied`: true when this request's `X-Egret-Sheet-Write` was the last accepted write and it was yours, so a retry can stop)", body = ErrorBody),
        (status = 413, description = "`sheet_too_large` (`details.kind: filled`, `limit`, `would`): the sheet tabs would hold more filled cells than the workspace's `sheets.max_cells`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn restore_version(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, v)): Path<(String, Uuid, i64)>,
    headers: HeaderMap,
) -> SheetsResult<Response> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    // `If-Match` stays optional here (S5 spec §9.1): absent restores over any version.
    let expected = match headers.contains_key("if-match") {
        true => Some(if_match(&headers)?),
        false => None,
    };
    let guard = write_guard(&ctx, &headers)?;
    let caps = doc_caps(&st, &limits);
    // The version is checked against the document it would replace, as a PUT is; the store then
    // restores only if the workbook has not moved since (`wb.rev`).
    let version = store::get_version(&st.db, ctx.workspace_id, wb.id, v)
        .await?
        .ok_or_else(|| Error::NotFound("version".into()))?;
    source::require_sql_authoring(&*st.pdp, &ctx, &version, Some(&wb.doc)).await?;
    let reset = crate::coedit::mode_of(&st, ctx.workspace_id).await?
        == crate::collab::dto::EditMode::Coedit;
    match store::restore_version_logged(
        &st.db,
        ctx.workspace_id,
        wb.id,
        &guard,
        expected,
        v,
        &caps,
        wb.rev,
        reset,
    )
    .await?
    {
        store::RestoreOutcome::Restored(mut wb) => {
            at_schema(&st, &mut wb.doc);
            audit::emit(
                &st.audit,
                &ctx,
                audit::VERSION_RESTORE,
                wb.id,
                wb.version,
                json!({ "restored_from": v }),
            );
            Ok(([(ETAG, etag(wb.rev))], Json(sent(wb))).into_response())
        }
        store::RestoreOutcome::WorkbookNotFound => Err(Error::NotFound("sheet".into()).into()),
        store::RestoreOutcome::VersionNotFound => Err(Error::NotFound("version".into()).into()),
        store::RestoreOutcome::Refused(breach) => Err(limit_breach(breach)),
        store::RestoreOutcome::VersionConflict {
            current_rev,
            applied,
        } => Err(domain(SheetsHttpError::VersionConflict {
            current_rev,
            applied,
        })),
        store::RestoreOutcome::Locked(row) => Err(lease_refused(&st, &ctx, id, row, false).await),
        store::RestoreOutcome::Lost(row) => Err(lease_refused(&st, &ctx, id, row, true).await),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
    summary = "Open a workbook tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 200, description = "Data tab: session pin, column metadata and data timestamp. Sheet tab: session and the computed grid (`sheet`, first 50,000 cells by row)", body = OpenTabResponse),
        (status = 400, description = "A pivot or chart tab whose source tab was deleted (`viz_source_missing`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); a sheet tab took too long to calculate (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn open_tab(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
) -> SheetsResult<Json<OpenTabResponse>> {
    open_or_refresh(&st, &ctx, id, &tab, audit::OPEN, limits.max_calc_columns)
        .await
        .map(Json)
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window",
    summary = "Read a window of rows",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = WindowRequest,
    responses(
        (status = 200, description = "Rows in the requested window", body = WindowResponse),
        (status = 202, description = "Index is being built; retry after Retry-After", body = WindowBuilding,
         headers(("Retry-After" = String, description = "Seconds until the next poll"))),
        (status = 400, description = "Invalid window request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled` (Sheets are off for this workspace); `window_build_too_large` (the engine cannot index this sort/filter); `window_build_unavailable` (the row index could not be built; retry)", body = ErrorBody),
    ),
)]
pub(crate) async fn read_window(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Response> {
    let raw = read_json(body)?;
    window_bounds_fit(&raw)?;
    let req: WindowRequest =
        serde_json::from_value(raw).map_err(|e| ValidationError::new("body", e.to_string()))?;
    // The workspace's `window_max_rows`, capped at the API maximum (plan B4).
    req.validate_with(limits.window_max_rows)?;
    let wb = readable_workbook(&st, &ctx, id).await?;
    let (doc, mut pins, as_of) = match &req.session {
        Some(token) => {
            let claims = st
                .signer
                .validate(
                    token,
                    wb.id,
                    &tab_key,
                    ctx.principal.user_id.0,
                    chrono::Utc::now(),
                )
                .map_err(session_error)?;
            // The tab doc is the saved version the session names (spec §6).
            let doc = st
                .session_version(ctx.workspace_id, wb.id, claims.ver)
                .await?
                .ok_or_else(|| domain(SheetsHttpError::SessionExpired))?;
            // That row can be rewritten in place: a changed source, sort or
            // filters ends the session rather than reading the new tab at the
            // old pins.
            if !claims.matches_tab(&*find_tab(&doc, &tab_key)?) {
                return Err(domain(SheetsHttpError::SessionExpired));
            }
            // Pinned data is as of the open that issued the session.
            let as_of = claims.issued_at();
            (doc, claims.snaps, as_of)
        }
        None => (wb.doc.clone(), BTreeMap::new(), chrono::Utc::now()),
    };
    let tab = find_tab(&doc, &tab_key)?;
    let tab = &*tab;
    let src = source::resolve(&st.db, &*st.pdp, &ctx, data_source(tab)?)
        .await
        .map_err(source_error)?;
    // Without a session the read is what an open would show: the refresh point, when there is one.
    let mut data_as_of = as_of;
    let mut pinned = req.session.is_some();
    let mut columns = None;
    if !pinned {
        let read = refresh::point::read_without_session(&st, &ctx, wb.id, &doc, tab, &src).await?;
        if let Some((read, point_at)) = read {
            data_as_of = point_at.unwrap_or(as_of);
            pins = read.pins;
            columns = Some(read.columns);
            pinned = true;
        }
    }
    let columns = match columns {
        Some(c) => c,
        None => describe(&st, &ctx, &src, &pins).await?,
    };
    // The rules as they are now, not as they were when the session was opened.
    let rules = cond_view::rules_of(&wb.doc, &tab_key);
    // Rows are matched across windows, counts, exports and copies by their place in one order, so
    // the first screen has it too. Only an engine or a source that cannot be ordered does without.
    let ordered = src.engine == egret_query_api::Engine::Trino
        && columns.iter().any(|c| window::is_orderable(&c.ty));
    if ordered
        || req.offset >= FIRST_SCREEN_ROWS
        || !tab.sort.is_empty()
        || !tab.filters.is_empty()
        || !tab.calculated.is_empty()
    {
        // The first screen is one top-N; past it, a bounded seek over the viewer's boundary index.
        let lookup_pins = if pinned {
            LookupPins::Session(&pins)
        } else {
            LookupPins::Current
        };
        let lookups = calc_lookups(&st, &ctx, &doc, tab, !rules.is_empty(), lookup_pins).await;
        let plan = calc_plan(
            tab,
            &src,
            &pins,
            &columns,
            &lookups,
            calc::now_for(req.session.as_ref().map(|_| as_of), as_of),
            limits.max_calc_columns,
        );
        let window = cond_view::Window {
            tab,
            src: &src,
            columns: &columns,
            calc: &plan,
            lookups: &lookups,
            session: req.session.as_deref(),
        };
        let colours = cond_view::begin(&st, &ctx, rules, window).await;
        return deep_window(
            &st, &ctx, wb.id, tab, &src, &pins, &columns, &plan, &req, data_as_of, colours,
        )
        .await;
    }
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let bare = calc::CalcPlan::bare(&src.from_clause(&pins), &columns);
    let window = cond_view::Window {
        tab,
        src: &src,
        columns: &columns,
        calc: &bare,
        lookups: &[],
        session: req.session.as_deref(),
    };
    let colours = cond_view::begin(&st, &ctx, rules, window).await;
    let sql = window::first_window_sql(
        src.engine,
        &src.from_clause(&pins),
        &names,
        req.offset,
        req.limit,
    );
    let result = st
        .exec
        .execute_as(
            ctx.workspace_id.0,
            src.database_id,
            ctx.principal.user_id,
            &sql,
            Limits {
                max_rows: req.limit as usize,
                timeout: WINDOW_TIMEOUT,
            },
        )
        .await
        .map_err(|e| scrubbed_engine_error(e, &src))?;
    let tag_columns = if result.columns.is_empty() {
        &columns
    } else {
        &result.columns
    };
    let rows = result
        .rows
        .iter()
        .take(req.limit as usize)
        .map(|r| window::row_cells(tag_columns, r))
        .collect::<Vec<_>>();
    let cond = colours_of(colours, &rows).await;
    Ok(Json(WindowResponse {
        offset: req.offset,
        rows,
        total: None,
        total_exact: false,
        session: req.session,
        data_as_of,
        cond,
    })
    .into_response())
}

/// What the table's rules set on the rows of the answer; `None` without a rule.
async fn colours_of(
    view: Option<cond_view::TableView>,
    rows: &[Vec<crate::dto::Cell>],
) -> Option<crate::cond_dto::WindowCond> {
    match view {
        Some(v) => Some(v.finish(rows).await),
        None => None,
    }
}

/// A sorted, filtered or deep window: `200 WindowResponse`, or `202
/// WindowBuilding` with `Retry-After` while the boundary index builds.
#[allow(clippy::too_many_arguments)]
async fn deep_window(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    workbook_id: Uuid,
    tab: &SheetTab,
    src: &ResolvedSource,
    pins: &BTreeMap<String, i64>,
    columns: &[egret_core::ColumnMeta],
    plan: &calc::CalcPlan,
    req: &WindowRequest,
    data_as_of: chrono::DateTime<chrono::Utc>,
    colours: Option<cond_view::TableView>,
) -> SheetsResult<Response> {
    use crate::deep::{WindowCall, WindowOutcome};
    if src.engine != egret_query_api::Engine::Trino {
        return Err(ValidationError::new(
            "source",
            "sorted, filtered or deep windows need a Trino source in S1",
        )
        .into());
    }
    let source_sql = src.from_clause(pins);
    let outcome = st
        .windows
        .window(
            Arc::clone(&st.exec),
            WindowCall {
                ws: ctx.workspace_id.0,
                workbook_id,
                viewer: ctx.principal.user_id,
                database_id: src.database_id,
                source_sql: &source_sql,
                plain_table: src.pin_target().is_some(),
                pins,
                columns,
                tab,
                calc: plan,
                offset: req.offset,
                limit: req.limit,
            },
        )
        .await
        .map_err(|e| deep_error(e, src))?;
    match outcome {
        WindowOutcome::Building { progress } => {
            let mut resp = (
                StatusCode::ACCEPTED,
                Json(WindowBuilding {
                    building: true,
                    progress: progress.clamp(0.0, 1.0),
                }),
            )
                .into_response();
            resp.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                HeaderValue::from(st.windows.retry_after_secs),
            );
            Ok(resp)
        }
        WindowOutcome::Rows { result, total } => {
            let tag_columns = if result.columns.is_empty() {
                columns
            } else {
                &result.columns
            };
            let rows = result
                .rows
                .iter()
                .take(req.limit as usize)
                .map(|r| {
                    if plan.has_calc() {
                        // Cells by the plan's own column types: errors become sentences.
                        plan.row_cells(r)
                    } else {
                        window::row_cells(tag_columns, r)
                    }
                })
                .collect::<Vec<_>>();
            let cond = colours_of(colours, &rows).await;
            Ok(Json(WindowResponse {
                offset: req.offset,
                rows,
                total,
                total_exact: total.is_some(),
                session: req.session.clone(),
                data_as_of,
                cond,
            })
            .into_response())
        }
    }
}

/// A window-service failure as an HTTP error (shared by window, count,
/// summary and edge).
fn deep_error(e: crate::deep::DeepError, src: &ResolvedSource) -> ApiError<SheetsHttpError> {
    use crate::deep::DeepError;
    match e {
        DeepError::Invalid(v) => v.into(),
        DeepError::Forbidden => domain(SheetsHttpError::SourceForbidden {
            object: src.object.clone(),
        }),
        DeepError::Engine(e) => scrubbed_engine_error(e, src),
        DeepError::TooLarge => domain(SheetsHttpError::WindowBuildTooLarge),
        DeepError::Build(msg) => {
            tracing::warn!(%msg, "sheets window: boundary index unavailable");
            domain(SheetsHttpError::WindowBuildUnavailable)
        }
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window-build",
    summary = "Cancel a window build",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 204, description = "Window build cancelled"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn cancel_window_build(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
) -> SheetsResult<StatusCode> {
    let wb = readable_workbook(&st, &ctx, id).await?;
    find_tab(&wb.doc, &tab_key)?;
    // Only the caller's own builds: the index and its build are per viewer.
    st.windows
        .cancel(wb.id, &tab_key, ctx.principal.user_id.0)
        .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/count",
    summary = "Count rows in a tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = CountRequest,
    responses(
        (status = 200, description = "Row count under the tab's filters", body = CountResponse),
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled` (Sheets are off for this workspace). Count never builds the row index, so it has no `window_build_*` errors", body = ErrorBody),
    ),
)]
pub(crate) async fn count_rows(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<CountResponse>> {
    let req: CountRequest = parse_body(body)?;
    let tc = tab_context(
        &st,
        &ctx,
        id,
        &tab_key,
        req.session.as_deref(),
        limits.max_calc_columns,
    )
    .await?;
    // A built boundary index already holds the exact filtered total.
    if let CacheStatus::Ready(index) = st.windows.cache.status(&tc.cache_key) {
        return Ok(Json(CountResponse {
            total: index.total,
            exact: true,
        }));
    }
    count::count(&tc.plan.resolved, &tc.exec)
        .await
        .map(Json)
        .map_err(|e| tab_error(e, &tc.src))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/summary",
    summary = "Summarize a column selection",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = SummaryRequest,
    responses(
        (status = 200, description = "Aggregates as decimal strings; null for non-numeric values", body = SummaryResponse),
        (status = 202, description = "Index is being built; retry after Retry-After", body = WindowBuilding,
         headers(("Retry-After" = String, description = "Seconds until the next poll"))),
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled` (Sheets are off for this workspace); `window_build_too_large` (the engine cannot index this sort/filter); `window_build_unavailable` (the row index could not be built; retry)", body = ErrorBody),
    ),
)]
pub(crate) async fn summarize_column(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Response> {
    let req: SummaryRequest = parse_body(body)?;
    let tc = tab_context(
        &st,
        &ctx,
        id,
        &tab_key,
        req.session.as_deref(),
        limits.max_calc_columns,
    )
    .await?;
    // A calculated column summarizes its value column. Fail fast on a bad column before any
    // index build.
    let column = tc.calc.summary_column(&req.column);
    tc.plan.resolved.column_type("column", &column)?;
    if let SummaryRows::Range(range) = &req.rows {
        summary::check_range(range)?;
    }
    let index = match &req.rows {
        SummaryRows::All(_) => None,
        SummaryRows::Range(_) => match ensure_index(&st, &ctx, &tc).await? {
            Ok(index) => Some(index),
            Err(progress) => return Ok(building(progress)),
        },
    };
    summary::summary(
        &tc.plan.resolved,
        &tc.exec,
        &column,
        &req.rows,
        index.as_deref(),
    )
    .await
    .map(|r| Json(r).into_response())
    .map_err(|e| tab_error(e, &tc.src))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/edge",
    summary = "Find the next edge row in a column",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = EdgeRequest,
    responses(
        (status = 200, description = "Row index of the next non-empty/empty boundary", body = EdgeResponse),
        (status = 202, description = "Index is being built; retry after Retry-After", body = WindowBuilding,
         headers(("Retry-After" = String, description = "Seconds until the next poll"))),
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled` (Sheets are off for this workspace); `window_build_too_large` (the engine cannot index this sort/filter); `window_build_unavailable` (the row index could not be built; retry)", body = ErrorBody),
    ),
)]
pub(crate) async fn find_edge(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Response> {
    let req: EdgeRequest = parse_body(body)?;
    let tc = tab_context(
        &st,
        &ctx,
        id,
        &tab_key,
        req.session.as_deref(),
        limits.max_calc_columns,
    )
    .await?;
    // A calculated column reads its rank: a formula cell is empty only when its value is.
    let column = tc.calc.edge_column(&req.column);
    tc.plan.resolved.column_type("column", &column)?;
    let index = match ensure_index(&st, &ctx, &tc).await? {
        Ok(index) => index,
        Err(progress) => return Ok(building(progress)),
    };
    edge::edge(
        &tc.plan.resolved,
        &tc.exec,
        &index,
        &column,
        req.from_row,
        req.dir,
        edge::EdgeLimits::default(),
    )
    .await
    .map(|r| Json(r).into_response())
    .map_err(|e| tab_error(e, &tc.src))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/refresh",
    summary = "Refresh a workbook data tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 200, description = "A new session pin and column metadata", body = OpenTabResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn refresh_tab(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
) -> SheetsResult<Json<OpenTabResponse>> {
    let opened =
        open_or_refresh(&st, &ctx, id, &tab, audit::REFRESH, limits.max_calc_columns).await?;
    // The old session's indexes (any pin, sort, filter) are this viewer's only.
    st.windows.cache.evict_scope(&IndexScope {
        workbook_id: id,
        tab,
        viewer: ctx.principal.user_id.0,
    });
    Ok(Json(opened))
}

// ── count / summary / edge plumbing (B6) ────────────────────────────────────

/// Seconds a client waits before polling a building index again.
const BUILDING_RETRY_AFTER_SECS: &str = "2";

/// One tab of one session, resolved for the caller.
pub(crate) struct TabContext {
    pub(crate) src: ResolvedSource,
    pub(crate) calc: calc::CalcPlan,
    pub(crate) plan: tab::TabPlan,
    exec: ViewerExec,
    pub(crate) index_key: crate::index::BoundaryIndexKey,
    pub(crate) cache_key: String,
}

pub(crate) fn parse_body<T: serde::de::DeserializeOwned>(
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<T> {
    let raw = read_json(body)?;
    serde_json::from_value(raw).map_err(|e| ValidationError::new("body", e.to_string()).into())
}

/// Resolve the session (or, without one, the current version at its refresh point) into the
/// tab's pinned source, column types, sort keys and bound filters.
pub(crate) async fn tab_context(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    tab_key: &str,
    session: Option<&str>,
    max_calc_columns: usize,
) -> SheetsResult<TabContext> {
    let wb = readable_workbook(st, ctx, id).await?;
    let viewer = ctx.principal.user_id.0;
    let (doc, mut pins, as_of) = match session {
        Some(token) => {
            let claims = st
                .signer
                .validate(token, wb.id, tab_key, viewer, chrono::Utc::now())
                .map_err(session_error)?;
            let doc = st
                .session_version(ctx.workspace_id, wb.id, claims.ver)
                .await?
                .ok_or_else(|| domain(SheetsHttpError::SessionExpired))?;
            // The version row can be rewritten in place: a changed source, sort
            // or filters ends the session on every route, as on `/window`.
            if !claims.matches_tab(&*find_tab(&doc, tab_key)?) {
                return Err(domain(SheetsHttpError::SessionExpired));
            }
            let as_of = claims.issued_at();
            (doc, claims.snaps, as_of)
        }
        None => (wb.doc.clone(), BTreeMap::new(), chrono::Utc::now()),
    };
    let tab = find_tab(&doc, tab_key)?.into_owned();
    let src = source::resolve(&st.db, &*st.pdp, ctx, data_source(&tab)?)
        .await
        .map_err(source_error)?;
    // Seek, count, summary and edge SQL is Trino-only (quoting, OFFSET/LIMIT).
    if src.engine != Engine::Trino {
        return Err(domain(SheetsHttpError::UnsupportedEngine));
    }
    // Without a session the read is what an open would show, as on `/window`.
    let at_point = match session {
        Some(_) => None,
        None => refresh::point::read_without_session(st, ctx, wb.id, &doc, &tab, &src).await?,
    };
    let pinned = session.is_some() || at_point.is_some();
    let columns = match at_point {
        Some((read, _)) => {
            pins = read.pins;
            read.columns
        }
        None => describe(st, ctx, &src, &pins).await?,
    };
    let lookup_pins = if pinned {
        LookupPins::Session(&pins)
    } else {
        LookupPins::Current
    };
    let at = ReadAt {
        pins: &pins,
        lookup_pins,
        now: calc::now_for(session.map(|_| as_of), as_of),
    };
    context_at(
        st,
        ctx,
        wb.id,
        &doc,
        &tab,
        src,
        &columns,
        at,
        max_calc_columns,
    )
    .await
}

/// The data a [`TabContext`] reads.
pub(crate) struct ReadAt<'a> {
    pub pins: &'a BTreeMap<String, i64>,
    pub lookup_pins: LookupPins<'a>,
    /// `NOW()` of its calculated columns.
    pub now: chrono::DateTime<chrono::Utc>,
}

/// Table `tab` of `doc` compiled for the caller at `at`. `columns` are what the caller sees of
/// `src` there ([`describe`], which checks the snapshot).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn context_at(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    workbook: Uuid,
    doc: &WorkbookDoc,
    tab: &SheetTab,
    src: ResolvedSource,
    columns: &[egret_core::ColumnMeta],
    at: ReadAt<'_>,
    max_calc_columns: usize,
) -> SheetsResult<TabContext> {
    let viewer = ctx.principal.user_id.0;
    let pins = at.pins;
    let source_sql = src.from_clause(pins);
    // The same tie-breaker the window uses, so one index serves every route.
    let key = st
        .windows
        .tie_key(
            &st.exec,
            ctx.workspace_id.0,
            src.database_id,
            ctx.principal.user_id,
            &source_sql,
            columns,
        )
        .await;
    let lookups = calc_lookups(st, ctx, doc, tab, false, at.lookup_pins).await;
    let calc = calc_plan(tab, &src, pins, columns, &lookups, at.now, max_calc_columns);
    let plan = tab::plan_tab(tab, &calc, columns, key.as_deref())?;
    let index_key = tab::index_key(
        tab::IndexScope {
            workspace_id: ctx.workspace_id.0,
            database_id: src.database_id,
            workbook_id: workbook,
            viewer,
        },
        tab,
        &source_sql,
        pins,
        &plan.resolved.keys,
        &calc.fingerprint,
        (st.windows.policy_clock)(),
    );
    let cache_key = index_key.cache_key();
    let exec = ViewerExec {
        exec: st.exec.clone(),
        ws: ctx.workspace_id.0,
        database_id: src.database_id,
        viewer: ctx.principal.user_id,
    };
    Ok(TabContext {
        src,
        calc,
        plan,
        exec,
        index_key,
        cache_key,
    })
}

/// The viewer's boundary index, or `Err(progress)` while it is still building
/// past the budget (the caller answers `202`).
async fn ensure_index(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    tc: &TabContext,
) -> SheetsResult<Result<Arc<BoundaryIndex>, f32>> {
    let resolved = &tc.plan.resolved;
    let sql = seek::boundary_index_sql_typed(
        &resolved.source_sql,
        &resolved.keys,
        &tc.plan.key_types,
        BOUNDARY_STEP,
        resolved.filter_sql(),
    )
    .map_err(|e| Error::Internal(anyhow::anyhow!("boundary index sql: {e}")))?;
    // Through the window service: one slot, one tracked engine query and one
    // cancel for every route that needs the index.
    match st
        .windows
        .ensure_index(
            &st.exec,
            crate::deep::IndexBuild {
                ws: ctx.workspace_id.0,
                database_id: tc.src.database_id,
                viewer: ctx.principal.user_id,
                key: tc.index_key.clone(),
                sql,
                params: resolved.filters.params.clone(),
                key_types: tc.plan.key_types.clone(),
            },
        )
        .await
        .map_err(|e| deep_error(e, &tc.src))?
    {
        BuildOutcome::Ready(index) => Ok(Ok(index)),
        BuildOutcome::Building { progress } => Ok(Err(progress)),
    }
}

/// `202 { building: true, progress }` with `Retry-After` (decision S1-6).
fn building(progress: f32) -> Response {
    (
        StatusCode::ACCEPTED,
        [(axum::http::header::RETRY_AFTER, BUILDING_RETRY_AFTER_SECS)],
        Json(WindowBuilding {
            building: true,
            progress,
        }),
    )
        .into_response()
}

/// Map a count/summary/edge failure. `IndexRequired` cannot happen here (the
/// routes ensure the index first) and is a server fault if it ever does.
pub(crate) fn tab_error(e: TabQueryError, src: &ResolvedSource) -> ApiError<SheetsHttpError> {
    match e {
        TabQueryError::Invalid(v) => v.into(),
        TabQueryError::Engine(e) => scrubbed_engine_error(e, src),
        other => Error::Internal(anyhow::anyhow!("{other}")).into(),
    }
}

/// Engine failures on count/summary/edge: a policy denial stays
/// `source_forbidden` and a rate limit stays 429; anything else is logged and
/// answered as a generic 500, so engine text (table names, SQL positions)
/// never reaches the client.
pub(crate) fn scrubbed_engine_error(e: Error, src: &ResolvedSource) -> ApiError<SheetsHttpError> {
    match e {
        Error::Forbidden => domain(SheetsHttpError::SourceForbidden {
            object: src.object.clone(),
        }),
        Error::TooManyRequests => Error::TooManyRequests.into(),
        other => Error::Internal(anyhow::anyhow!("sheets tab query failed: {other}")).into(),
    }
}

const WINDOW_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const SNAPSHOT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The workbook, if it is live (not trashed) and the caller may read it.
pub(crate) async fn readable_workbook(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> SheetsResult<Workbook> {
    let (obj, wb) = resolve(st, ctx, id).await?;
    require_object(&*st.pdp, ctx, PERM_READ, obj).await?;
    if wb.deleted_at.is_some() {
        return Err(Error::NotFound("sheet".into()).into());
    }
    Ok(wb)
}

/// The source of a data tab. Sheet tabs have none; their routes answer `501` until B6.
pub(crate) fn data_source(tab: &SheetTab) -> SheetsResult<&TabSource> {
    tab.source
        .as_ref()
        .ok_or_else(|| domain(SheetsHttpError::NotImplemented))
}

/// The tab `key` names: a tab by key, or a table, pivot or chart object by id (G2: a table
/// object is read as the data tab it replaced, keyed by its id). A host sheet key stays the
/// sheet tab, never the table inside it.
pub(crate) fn find_tab<'a>(
    doc: &'a WorkbookDoc,
    key: &str,
) -> SheetsResult<std::borrow::Cow<'a, SheetTab>> {
    doc::resolve_tab(doc, key).ok_or_else(|| Error::NotFound("tab".into()).into())
}

pub(crate) fn session_error(e: SessionError) -> ApiError<SheetsHttpError> {
    domain(match e {
        SessionError::Invalid => SheetsHttpError::InvalidSession,
        SessionError::WrongViewer => SheetsHttpError::SessionForbidden,
        SessionError::Expired => SheetsHttpError::SessionExpired,
    })
}

pub(crate) fn source_error(e: SourceError) -> ApiError<SheetsHttpError> {
    match e {
        SourceError::Forbidden { object } => domain(SheetsHttpError::SourceForbidden { object }),
        SourceError::NotFound(what) => Error::NotFound(what).into(),
        SourceError::Invalid(v) => v.into(),
        SourceError::Core(e) => e.into(),
    }
}

pub(crate) async fn describe(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    pins: &BTreeMap<String, i64>,
) -> SheetsResult<Vec<egret_core::ColumnMeta>> {
    // Every read of a table starts here, so none goes to a snapshot this person may not read.
    // The pins were chosen for them; only a session can still hold one: it opens again.
    if let Some((_, snap)) = crate::pin_guard::pinned(src, pins) {
        if !crate::pin_guard::holds(st, ctx, src, snap).await {
            return Err(domain(SheetsHttpError::SessionExpired));
        }
    }
    describe_unscrubbed(st, ctx, src, pins)
        .await
        .map_err(|e| match e {
            // Expired, or the table was dropped and made again: opening it again helps.
            e if crate::pin_guard::pinned(src, pins).is_some()
                && crate::refresh::point::snapshot_gone(&e) =>
            {
                domain(SheetsHttpError::SessionExpired)
            }
            e => scrubbed_engine_error(e, src),
        })
}

/// [`describe`] with the engine's own error: for a caller that has to tell a missing table from
/// an engine that is down. Its text never goes to a client.
pub(crate) async fn describe_unscrubbed(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    pins: &BTreeMap<String, i64>,
) -> Result<Vec<egret_core::ColumnMeta>, Error> {
    st.exec
        .describe_as(
            ctx.workspace_id.0,
            src.database_id,
            ctx.principal.user_id,
            &src.describe_sql(pins),
        )
        .await
}

/// What a person is told about a source the engine answered it cannot read.
fn source_missing(spec: &TabSource, src: &ResolvedSource) -> ApiError<SheetsHttpError> {
    let message = match spec {
        TabSource::Table { .. } => format!(
            "{} could not be read: it does not exist, or it is not a table. Check its name.",
            src.object
        ),
        _ => "The query of this table could not be read. Check its SQL and the tables it names."
            .to_string(),
    };
    domain(SheetsHttpError::SourceMissing { message })
}

/// G3 A6: the caller must be able to read a source before a document stores it. The order is the
/// permission first (`query:run` for SQL text, the object read of a dataset or saved query),
/// then the engine as the caller, which is where a physical table's grants are checked: a
/// refusal is 403 `source_forbidden` and nothing is stored. With `strict` (a width is needed,
/// `auto_cols`) any other failure is an error too; without it an unverifiable source (the
/// database is gone, the engine is down) is left to the reads, which check the viewer every time.
/// Returns the columns the caller sees when the describe worked.
pub(crate) async fn probe_source(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    spec: &TabSource,
    strict: bool,
) -> SheetsResult<Option<Vec<egret_core::ColumnMeta>>> {
    if matches!(spec, TabSource::Sql { .. }) {
        require(&*st.pdp, ctx, source::QUERY_RUN).await?;
    }
    let src = match source::resolve(&st.db, &*st.pdp, ctx, spec).await {
        Ok(src) => src,
        Err(e @ SourceError::Forbidden { .. }) => return Err(source_error(e)),
        Err(e) if strict => return Err(source_error(e)),
        Err(_) => return Ok(None),
    };
    match describe_unscrubbed(st, ctx, &src, &BTreeMap::new()).await {
        Ok(cols) => Ok(Some(cols)),
        Err(e @ Error::Forbidden) => Err(scrubbed_engine_error(e, &src)),
        Err(_) if !strict => Ok(None),
        // The statement is egret's own, so the engine refusing it means the source.
        Err(Error::InvalidInput(_) | Error::NotFound(_)) => Err(source_missing(spec, &src)),
        Err(e) => Err(scrubbed_engine_error(e, &src)),
    }
}

/// [`probe_source`] for every source of `doc`, each once and four at a time. The first refusal in
/// document order is the answer.
async fn probe_sources(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    doc: &WorkbookDoc,
) -> SheetsResult<()> {
    use futures_util::{StreamExt, TryStreamExt};
    let mut sources: Vec<TabSource> = Vec::new();
    for src in source::sources_of(doc) {
        if !sources.contains(src) {
            sources.push(src.clone());
        }
    }
    futures_util::stream::iter(sources)
        .map(|src| async move { probe_source(st, ctx, &src, false).await })
        .buffered(4)
        .try_for_each(|_| async { Ok(()) })
        .await
}

fn snapshot_id(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Current Iceberg snapshot of the source table. `None` when the source is not
/// a pinnable table (view, SQL, StarRocks, not Iceberg, empty table): such tabs
/// read live and open with `pinned: false` and no session.
///
/// The PDP already ran in [`source::resolve`]; before any `$history` read the
/// viewer's own unpinned `describe` runs, so a caller the engine refuses fails
/// here (`source_forbidden`) and never triggers the service read.
///
/// The id is read with the connection's **service** identity: it is metadata,
/// and a viewer must never need a grant on `$history` to get a pinned session.
/// Nothing else runs as the service — the caller's `describe` and every window,
/// count, summary and edge statement run as the viewer, `FOR VERSION AS OF` this
/// id, so the viewer's row filters and masks still apply. Any failure of the
/// service read falls back to the viewer's own read of `$history`
/// ([`viewer_snapshot`]), which opens unpinned when the viewer is refused or
/// there is no `$history`: access to the data is decided by the viewer's own
/// `describe` right after.
///
/// `None` too when `ctx` may not read the table at that snapshot ([`crate::pin_guard`]).
pub(crate) async fn current_snapshot(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
) -> SheetsResult<Option<(String, i64)>> {
    let found = newest_snapshot(st, ctx, src).await?;
    Ok(match found {
        Some((_, snap)) if !crate::pin_guard::holds(st, ctx, src, snap).await => None,
        found => found,
    })
}

/// [`current_snapshot`] whoever may read it: for a refresh, which stores the id for everybody and
/// shows no value. Each reader is checked when they read there.
pub(crate) async fn newest_snapshot(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
) -> SheetsResult<Option<(String, i64)>> {
    let Some(target) = src.pin_target() else {
        return Ok(None);
    };
    let (Some(catalog), Some(key)) = (target.catalog.as_deref(), target.key()) else {
        return Ok(None);
    };
    // Engines without Iceberg snapshots read live.
    if target.snapshot_sql(src.engine).is_none() {
        return Ok(None);
    }
    // The viewer's own access first (#1307): a caller the engine refuses on the
    // table gets that refusal and never makes the service read `$history`.
    describe(st, ctx, src, &BTreeMap::new()).await?;
    let (read, ()) = tokio::join!(
        st.exec.current_snapshot_as_service(
            ctx.workspace_id.0,
            src.database_id,
            catalog,
            &target.schema,
            &target.table,
            SNAPSHOT_TIMEOUT,
        ),
        crate::pin_guard::prefetch(st, ctx, src),
    );
    match read {
        Ok(id) => Ok(id.map(|id| (key, id))),
        Err(e) => {
            // The service may hold no grant on the catalog (a governed engine's
            // delegator only impersonates). A viewer who can read `$history`
            // themselves still gets a pin; otherwise open unpinned.
            let viewer = viewer_snapshot(st, ctx, src, &key).await?;
            if viewer.is_none() {
                tracing::warn!(error = %e, table = %key, "sheets snapshot read failed; opening unpinned");
            }
            Ok(viewer)
        }
    }
}

/// The snapshot id read as the viewer: the fallback when the service read
/// fails. A refusal or a missing `$history` is "no pin" (the viewer's
/// `describe` decides access); any other engine error fails the open.
async fn viewer_snapshot(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    key: &str,
) -> SheetsResult<Option<(String, i64)>> {
    let Some(sql) = src.pin_target().and_then(|t| t.snapshot_sql(src.engine)) else {
        return Ok(None);
    };
    let res = st
        .exec
        .execute_as(
            ctx.workspace_id.0,
            src.database_id,
            ctx.principal.user_id,
            &sql,
            Limits {
                max_rows: 1,
                timeout: SNAPSHOT_TIMEOUT,
            },
        )
        .await;
    match res {
        Ok(r) => Ok(r
            .rows
            .first()
            .and_then(|row| row.first())
            .and_then(snapshot_id)
            .map(|id| (key.to_string(), id))),
        // The viewer may read the table but not its `$history` metadata table
        // (Ranger often grants the table alone): read it live, unpinned. A
        // viewer who cannot read the table itself is refused by `describe`.
        Err(Error::Forbidden) => Ok(None),
        // No `$history` table: a view or a non-Iceberg table. Read live.
        Err(Error::NotFound(_) | Error::InvalidInput(_)) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// How [`calc_lookups`] pins the lookup tables a tab's formulas read.
#[derive(Clone, Copy)]
pub(crate) enum LookupPins<'a> {
    /// Unversioned: formula checks, and the open of an unpinned tab.
    Live,
    /// Each lookup table `FOR VERSION AS OF` its current snapshot: a read without a session.
    Current,
    /// The snapshots the session took at open ([`lookup_snapshots`]), so every page of one
    /// session compiles the same relation and keeps one calc fingerprint, index key and row
    /// order even when a lookup table gets new data mid-session. A lookup the session holds no
    /// snapshot for (a view, or no `$history` access at open) reads live, as it did at open.
    Session(&'a BTreeMap<String, i64>),
}

/// The lookup tabs of `tab` the viewer can resolve, on Trino (lookups are Trino-only).
pub(crate) async fn lookup_sources(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    doc: &WorkbookDoc,
    tab: &SheetTab,
) -> Vec<(SheetTab, ResolvedSource)> {
    let mut out = Vec::new();
    if tab.calculated.is_empty() {
        return out;
    }
    let sources = doc::data_sources(doc);
    for other in calc::lookup_tab_names(tab, &sources) {
        let Ok(spec) = data_source(other) else {
            continue;
        };
        let Ok(src) = source::resolve(&st.db, &*st.pdp, ctx, spec).await else {
            continue;
        };
        if src.engine == Engine::Trino {
            out.push((other.clone(), src));
        }
    }
    out
}

/// The newest snapshot of every lookup table `tab`'s formulas read: what a refresh adds to the
/// workbook's point.
pub(crate) async fn lookup_snapshots(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    doc: &WorkbookDoc,
    tab: &SheetTab,
) -> BTreeMap<String, i64> {
    let mut snaps = BTreeMap::new();
    for (_, src) in lookup_sources(st, ctx, doc, tab).await {
        if let Ok(Some((key, snap))) = newest_snapshot(st, ctx, &src).await {
            snaps.insert(key, snap);
        }
    }
    snaps
}

/// The other data tabs `tab`'s formulas read, resolved and described as the viewer. A tab the
/// viewer cannot resolve or read is left out: its formulas then show `#REF!`. Mask flags are read
/// only when `with_masks` (the open response).
///
/// Lookups are pinned per [`LookupPins`]: a pinned lookup is part of the compiled relation, and
/// with it of the calc fingerprint in the index key, so an index built over other lookup data is
/// never reused. A lookup with no snapshot (a view, a SQL source) reads live and is bounded by
/// the index's policy bucket only.
pub(crate) async fn calc_lookups(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    doc: &WorkbookDoc,
    tab: &SheetTab,
    with_masks: bool,
    pins: LookupPins<'_>,
) -> Vec<calc::LookupSource> {
    let mut out = Vec::new();
    for (other, src) in lookup_sources(st, ctx, doc, tab).await {
        let mut live = BTreeMap::new();
        match pins {
            LookupPins::Live => {}
            LookupPins::Current => {
                if let Ok(Some((key, snap))) = current_snapshot(st, ctx, &src).await {
                    live.insert(key, snap);
                }
            }
            // `from_clause` reads only this table's own key from the map.
            // One the viewer may no longer read at its snapshot is read as it is now.
            LookupPins::Session(session) => {
                live.clone_from(session);
                crate::pin_guard::keep(st, ctx, &src, &mut live).await;
            }
        }
        let Ok(columns) = describe(st, ctx, &src, &live).await else {
            continue;
        };
        let masked = if with_masks {
            let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
            crate::mask::flags(&st.db.pool, ctx, &src, &names).await
        } else {
            Vec::new()
        };
        out.push(calc::LookupSource {
            name: other.name.clone(),
            tab_key: other.key.clone(),
            from_clause: src.from_clause(&live),
            columns,
            database: src.database_id.to_string(),
            masked,
        });
    }
    out
}

/// `tab`'s calculated columns compiled over its pinned source for this viewer; the bare source
/// when it has none.
#[allow(clippy::too_many_arguments)]
pub(crate) fn calc_plan(
    tab: &SheetTab,
    src: &ResolvedSource,
    pins: &BTreeMap<String, i64>,
    columns: &[egret_core::ColumnMeta],
    lookups: &[calc::LookupSource],
    now: chrono::DateTime<chrono::Utc>,
    max_calc_columns: usize,
) -> calc::CalcPlan {
    let from = src.from_clause(pins);
    if tab.calculated.is_empty() {
        return calc::CalcPlan::bare(&from, columns);
    }
    let database = src.database_id.to_string();
    calc::plan(&calc::CalcInput {
        tab,
        from_clause: &from,
        columns,
        database: &database,
        lookups,
        engine: src.engine,
        now: calc::now_context(now),
        max_calc_columns,
    })
}

async fn open_or_refresh(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    tab_key: &str,
    action: &str,
    max_calc_columns: usize,
) -> SheetsResult<OpenTabResponse> {
    // An open that met a workbook which moved on (its sheet content pruned by a save since the
    // row was read) runs once more on the fresh row.
    match open_once(st, ctx, id, tab_key, action, max_calc_columns).await {
        Err(e) if crate::routes_cells::moved_on(&e) => {
            open_once(st, ctx, id, tab_key, action, max_calc_columns).await
        }
        done => done,
    }
}

async fn open_once(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    tab_key: &str,
    action: &str,
    max_calc_columns: usize,
) -> SheetsResult<OpenTabResponse> {
    let wb = readable_workbook(st, ctx, id).await?;
    let tab = find_tab(&wb.doc, tab_key)?;
    let tab = &*tab;
    match tab.kind {
        TabKind::Sheet => crate::routes_cells::open_sheet(st, ctx, &wb, tab, tab, action).await,
        TabKind::Data => open_data(st, ctx, &wb, tab, tab, action, max_calc_columns).await,
        TabKind::Pivot | TabKind::Chart => {
            open_viz(st, ctx, &wb, tab, action, max_calc_columns).await
        }
    }
}

/// `open` of a pivot or chart tab (S3 spec §6.2): the session and columns of the data tab it
/// reads (through the pivot, for a chart on a pivot), or the S2 sheet session and no columns
/// for a range chart; `kind` and `viz_source` are the opened tab's own.
async fn open_viz(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    action: &str,
    max_calc_columns: usize,
) -> SheetsResult<OpenTabResponse> {
    let viz = tab
        .viz
        .as_ref()
        .ok_or_else(|| ValidationError::new("viz", "this tab has no viz"))?;
    // Spec §6.3: the same `viz_source_missing` and sentence as `viz/run` and `viz/drill`.
    let missing = || {
        crate::viz::run::viz_http(
            crate::viz::VizError::SourceMissing,
            &crate::viz::Labels::new("chart", "", &[]),
        )
    };
    let resolved = viz_source_tab(&wb.doc, &viz.source).ok_or_else(missing)?;
    let mut resp = if resolved.kind == TabKind::Sheet {
        let mut r = crate::routes_cells::open_sheet(st, ctx, wb, &resolved, tab, action).await?;
        // The grid belongs to the sheet tab; a range chart is computed on the server.
        r.sheet = None;
        r
    } else {
        open_data(st, ctx, wb, &resolved, tab, action, max_calc_columns).await?
    };
    resp.kind = tab.kind;
    resp.viz_source = Some(viz.source.clone());
    Ok(resp)
}

/// The tab a viz source reads rows from: the data tab of `{tab}`, the data tab under the pivot
/// of `{pivot}`, or the sheet tab of `{range}`. `None` when it is not in `doc` or is the wrong
/// kind (a saved doc never has that: `doc::check_viz_tabs`).
pub(crate) fn viz_source_tab<'a>(
    doc: &'a WorkbookDoc,
    source: &VizSource,
) -> Option<std::borrow::Cow<'a, SheetTab>> {
    use std::borrow::Cow;
    let data = |key: &str| doc::resolve_source(doc, key).map(|s| Cow::Owned(s.to_data_tab()));
    match source {
        VizSource::Tab(k) => data(k),
        VizSource::Pivot(k) => match &doc::resolve_viz(doc, k)
            .filter(|(t, v)| v.viz_type == "pivot_table" || t.kind == TabKind::Pivot)?
            .1
            .source
        {
            VizSource::Tab(d) => data(d),
            _ => None,
        },
        VizSource::Range(r) => doc
            .tabs
            .iter()
            .find(|t| t.key == r.tab && t.kind == TabKind::Sheet)
            .map(Cow::Borrowed),
    }
}

/// `open` of data tab `tab`, audited as an open of `opened` (the tab itself, or the pivot or
/// chart that reads it). The session is always `tab`'s.
async fn open_data(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    opened: &SheetTab,
    action: &str,
    max_calc_columns: usize,
) -> SheetsResult<OpenTabResponse> {
    let src = source::resolve(&st.db, &*st.pdp, ctx, data_source(tab)?)
        .await
        .map_err(source_error)?;
    // A personal Refresh reads the latest data and never the shared point (O7).
    let at = refresh::point::open_at(st, wb.id, action == audit::REFRESH).await?;
    let now = chrono::Utc::now();
    // The session also pins every lookup table at this open: its pages read them there.
    let refresh::point::TabRead {
        primary,
        columns,
        pins,
        mut warnings,
    } = refresh::point::read_tab(st, ctx, &wb.doc, tab, &src, &at).await?;
    let point_at = primary.point_at(&at);
    let open_pins = primary.pins;
    let pinned = !pins.is_empty();
    let session_pins = pins.clone();
    let session = pinned.then(|| {
        st.signer.encode(
            &SessionClaims::new(
                wb.id,
                tab.key.clone(),
                ctx.principal.user_id.0,
                wb.version,
                pins,
                now,
            )
            .for_tab(tab),
        )
    });
    audit::emit(
        &st.audit,
        ctx,
        action,
        wb.id,
        wb.version,
        json!({ "tab": opened.key, "pinned": pinned }),
    );
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let masked = crate::mask::flags(&st.db.pool, ctx, &src, &names).await;
    let lookup_pins = if pinned {
        LookupPins::Session(&session_pins)
    } else {
        LookupPins::Live
    };
    let lookups = calc_lookups(st, ctx, &wb.doc, tab, true, lookup_pins).await;
    let plan = calc_plan(
        tab,
        &src,
        &open_pins,
        &columns,
        &lookups,
        now,
        max_calc_columns,
    );
    let (stale, stale_warnings) = collect_stale(tab, &columns, &plan);
    warnings.extend(stale_warnings);
    Ok(OpenTabResponse {
        kind: TabKind::Data,
        session,
        columns: plan.open_columns(tab, &masked, &lookups),
        data_as_of: point_at.unwrap_or(now),
        pinned,
        sheet: None,
        viz_source: None,
        stale,
        warnings,
        refresh_mode: at.mode,
        point_at,
        objects: Vec::new(),
        pivots_pending: false,
    })
}

/// The columns and pin state of table object `tab` (a table read as a data tab) as this viewer
/// sees them: the same describe, mask and calculated-column steps as `open` of a data tab, with
/// the reason (G3 C8) when it has none: the caller may not read the source, or the source could
/// not be read now. Reads what `reads` resolved for the source, the snapshot the sheet's formulas
/// read it at; the third value is the refresh point's time when this table was read there,
/// `None` when the latest data was read.
pub(crate) async fn table_columns_checked(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    reads: &refresh::point::Reads,
) -> Result<
    (
        Vec<crate::dto::ColumnMeta>,
        bool,
        Option<chrono::DateTime<chrono::Utc>>,
    ),
    crate::dto::ObjectHeaderError,
> {
    use crate::dto::ObjectHeaderError as E;
    let spec = data_source(tab).map_err(|_| E::SourceError)?;
    let src = source::resolve(&st.db, &*st.pdp, ctx, spec)
        .await
        .map_err(|e| match e {
            SourceError::Forbidden { .. } => E::SourceForbidden,
            _ => E::SourceError,
        })?;
    let at = &reads.at;
    let viewer = ctx.principal.user_id.0;
    let kept = &st.sheets.viz.pivots.described;
    let chosen = match reads.primary(st, ctx, &src).await {
        Ok(p) => p,
        Err(refresh::point::ReadFail::Forbidden) => {
            kept.forget(viewer, &src);
            return Err(E::SourceForbidden);
        }
        // Neither the point nor the latest can be read.
        Err(_) if at.held(&src).is_some() => return Err(E::SourceError),
        // A current snapshot that cannot be read leaves the header live.
        Err(_) => refresh::point::choose_primary(at, None),
    };
    let point_at = chosen.point_at(at);
    let pins = chosen.pins;
    let map_err = |e: ApiError<SheetsHttpError>| match e {
        ApiError::Domain(SheetsHttpError::SourceForbidden { .. }) => E::SourceForbidden,
        _ => E::SourceError,
    };
    let columns = match chosen.columns {
        Some(c) => c,
        None => {
            use crate::describe_cache::DescribeKey;
            let key = DescribeKey::new(viewer, &src, &pins);
            let known = key.as_ref().filter(|_| reads.in_session());
            match known.and_then(|k| kept.get(k)) {
                Some(c) => c,
                None => {
                    let asked = describe(st, ctx, &src, &pins).await;
                    match (&asked, key) {
                        (Ok(c), Some(k)) => kept.put(k, c.clone()),
                        (Ok(_), None) => {}
                        (Err(_), _) => kept.forget(viewer, &src),
                    }
                    asked.map_err(map_err)?
                }
            }
        }
    };
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let masked = crate::mask::flags(&st.db.pool, ctx, &src, &names).await;
    let lookups = calc_lookups(st, ctx, &wb.doc, tab, true, LookupPins::Live).await;
    let plan = calc_plan(
        tab,
        &src,
        &pins,
        &columns,
        &lookups,
        chrono::Utc::now(),
        crate::doc::MAX_CALC_COLUMNS,
    );
    Ok((
        plan.open_columns(tab, &masked, &lookups),
        !pins.is_empty(),
        point_at,
    ))
}

/// The stale references of data tab `tab` for this viewer and their `stale_refs` warning
/// (S4 spec §4.7). Reads skip them; the doc is never changed here.
fn collect_stale(
    tab: &SheetTab,
    columns: &[egret_core::ColumnMeta],
    plan: &calc::CalcPlan,
) -> (Vec<crate::dto::StaleRef>, Vec<crate::dto::TabWarning>) {
    let stale = crate::stale::collect_stale(tab, columns, plan);
    let warnings = crate::stale::warning(tab, &stale).into_iter().collect();
    (stale, warnings)
}

#[cfg(test)]
mod if_match_tests {
    use super::*;

    fn parse(v: &str) -> SheetsResult<i64> {
        let mut h = HeaderMap::new();
        h.insert("if-match", HeaderValue::from_str(v).unwrap());
        if_match(&h)
    }

    #[test]
    fn reads_a_strong_a_bare_and_a_weak_revision_tag() {
        assert_eq!(parse("\"7\"").ok(), Some(7));
        assert_eq!(parse("7").ok(), Some(7));
        assert_eq!(parse(" \"12\" ").ok(), Some(12));
        assert_eq!(parse("W/\"7\"").ok(), Some(7));
        assert_eq!(parse(" W/\"7\" ").ok(), Some(7));
    }

    #[test]
    fn rejects_an_unbalanced_signed_or_bare_weak_tag() {
        for bad in [
            "\"7",
            "7\"",
            "\"\"",
            "\"",
            "+7",
            "-7",
            "\"+7\"",
            "\"-7\"",
            "\"\"7\"\"",
            "",
            "*",
            "W/7",
            "W/\"x\"",
            "W/",
            "W/\"7",
            "W/\"+7\"",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} must be refused");
        }
    }
}
