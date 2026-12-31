//! Workspace-scoped management routes for flow drafts and their published
//! versions (W1 Task 7, spec §10).
//!
//! ```text
//! GET    /api/ws/{workspace}/workflows/schema
//! GET    /api/ws/{workspace}/workflows/flows
//! POST   /api/ws/{workspace}/workflows/flows
//! POST   /api/ws/{workspace}/workflows/flows/validate
//! GET    /api/ws/{workspace}/workflows/flows/{id}
//! PUT    /api/ws/{workspace}/workflows/flows/{id}
//! DELETE /api/ws/{workspace}/workflows/flows/{id}
//! POST   /api/ws/{workspace}/workflows/flows/{id}/validate
//! POST   /api/ws/{workspace}/workflows/flows/{id}/publish
//! GET    /api/ws/{workspace}/workflows/flows/{id}/versions
//! GET    /api/ws/{workspace}/workflows/flows/{id}/versions/{version}
//! GET    /api/ws/{workspace}/workflows/flows/{id}/triggers              (triggers::routes)
//! GET    /api/ws/{workspace}/workflows/triggers
//! PUT    /api/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/disabled
//! PUT    /api/ws/{workspace}/workflows/triggers/disabled
//! POST   /api/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/backfill   (triggers::backfill_routes)
//! PUT    /api/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/backfill/paused
//! DELETE /api/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/backfill
//! PUT    /api/ws/{workspace}/workflows/triggers/backfill/paused
//! POST   /api/ws/{workspace}/workflows/triggers/backfill/delete
//! POST   /api/ws/{workspace}/workflows/flows/graph
//! GET    /api/ws/{workspace}/workflows/flows/{id}/graph
//! POST   /api/ws/{workspace}/workflows/flows/{id}/executions
//! POST   /api/ws/{workspace}/workflows/flows/{id}/executions/validate
//! GET    /api/ws/{workspace}/workflows/executions
//! GET    /api/ws/{workspace}/workflows/executions/{id}
//! DELETE /api/ws/{workspace}/workflows/executions/{id}
//! GET    /api/ws/{workspace}/workflows/executions/{id}/logs
//! DELETE /api/ws/{workspace}/workflows/executions/{id}/logs
//! GET    /api/ws/{workspace}/workflows/executions/{id}/logs/download
//! GET    /api/ws/{workspace}/workflows/executions/{id}/file          (storage::routes)
//! GET    /api/ws/{workspace}/workflows/executions/{id}/file/metas
//! GET    /api/ws/{workspace}/workflows/executions/{id}/file/preview
//! POST   /api/ws/{workspace}/workflows/executions/{id}/resume
//! POST   /api/ws/{workspace}/workflows/executions/{id}/replay
//! POST   /api/ws/{workspace}/workflows/executions/{id}/kill
//! POST   /api/ws/{workspace}/workflows/executions/{id}/restart
//! POST   /api/ws/{workspace}/workflows/executions/{id}/task-runs/{task_run_id}/state
//! POST   /api/ws/{workspace}/workflows/executions/{id}/status
//! POST   /api/ws/{workspace}/workflows/executions/{id}/labels
//! ```
//!
//! Mounted under `/ws/{workspace}/workflows/...` here, **not**
//! `/api/ws/...` — `egret-server` nests this router under `/api`
//! (`crates/egret-server/src/lib.rs`, beside `egret_dataapi::management_router()`),
//! and `WsContext`'s feature-entitlement gate only recognises a path
//! beginning `/api/ws/` or `/ws/` (`crates/egret-dataapi/src/routes.rs:2307`'s
//! own comment states the same convention; `every_workspace_scoped_route_is_
//! mounted_under_api_ws` in `egret-server` holds it to CI). The `workflows`
//! feature key W0 registered claims the `workflows` prefix
//! (`egret-workspace/src/features.rs`) — these are the first routes ever to
//! land under it, so `the_workflows_entitlement_gates_these_routes` (this
//! crate's `tests/routes.rs`) is what first proves the rule actually bites
//! rather than sitting inert.
//!
//! **Two permissions, flat, following how `egret-dataapi`'s handlers do
//! it:** [`WF_READ`] for every route that only looks, [`WF_MANAGE`] for
//! every route that writes (including `/validate`, which runs no query
//! against anything but IS an authoring action — same reasoning
//! `data_api_endpoint:manage` gates `POST .../validate` in `egret-dataapi`).
//! egret's permissions never imply one another, so a role holding only
//! `:read` cannot create, edit, delete, validate, or publish a flow.
//!
//! **A third, [`WF_USE_SECRETS`] (W5b fix round 1)**, on top of `:manage`
//! for the three routes that write a flow's source -- create, update,
//! publish -- when that source can call `secret()`. See
//! [`require_secret_use`].
//!
//! **`POST .../validate` parses and validates the REQUEST BODY, not the
//! stored draft** — spec §10's whole reason for the route existing
//! separately from `PUT`: the editor calls it on every keystroke-pause, and
//! it must not require the in-progress edit to be saved first. `{id}` still
//! has to name a real flow in the caller's workspace (a 404 for a missing or
//! foreign one, like every other route here) — it scopes WHO may ask the
//! question, not WHAT gets validated.
//!
//! **`GET /flows/{id}` and `GET /flows` both recompute the validation report
//! fresh from the stored `source` on every read**, rather than storing one:
//! a draft's source can change between reads (`PUT`), and a stale report
//! would tell an author their flow still has an error they already fixed —
//! or hide one they just introduced.

use crate::bulk;
use std::sync::Arc;

use axum::extract::{FromRef, Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::Event;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use egret_auth::session::SessionService;
use egret_core::authz::{require_object, ObjectRef};
use egret_core::{Ack, Error, Result as EgretResult, WorkspacePath};
use egret_workspace::context::WsContext;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::executor::RunState;
use crate::logs::{LogLevel, LogQuery, LogRepo, StoredLine};
use crate::repo::{
    CreateFlowInput, ExecutionDetail, ExecutionFilter, ExecutionRepo, ExecutionRow, FlowRepo,
    FlowRow, FlowVersionRow, ListFilter, Page, TaskRunRow, UpdateFlowInput, DEFAULT_PAGE_LIMIT,
    MAX_PAGE_LIMIT,
};
use crate::spec::{parse, validate_source, Finding, ValidationReport};
use crate::storage::multipart::{
    is_length_limit, is_multipart, multipart_body_limit, multipart_refusal, HeaderBudget,
    MultipartGate,
};
/// Moved to [`crate::storage::multipart`] (W9b Task 8); re-exported where
/// W9a's tests and callers name them.
pub use crate::storage::multipart::{
    EXPORT_TOTAL_TIMEOUT, MAX_MULTIPART_HEADER_BYTES, MULTIPART_OVERHEAD_BYTES,
    UPLOAD_IDLE_TIMEOUT, UPLOAD_TOTAL_TIMEOUT,
};
use egret_workflow_api::WorkflowRefPort;

/// View flow drafts, their validation report, and their published versions.
pub const WF_READ: &str = "workflow:read";
/// Create, edit, publish and delete flow drafts. Implies no `:read` — a
/// role holding only `:manage` could author flows it could never list.
pub const WF_MANAGE: &str = "workflow:manage";

/// Save or publish a flow whose content can call `secret()` (W5b fix round 1,
/// I3). Checked on EVERY write of a flow's source -- `create_flow`,
/// `update_flow` -- and at `publish_flow`, by [`require_secret_use`]: every
/// execution path runs the stored draft (`workflow.flows.source`), not a
/// published version, so a gate at publish alone would be walked round by
/// saving and starting. It is in addition to [`WF_MANAGE`], never instead.
pub const WF_USE_SECRETS: &str = "workflow:use_secrets";

/// The refusal [`require_secret_use`] answers, naming the permission.
pub const USE_SECRETS_REFUSAL: &str = "forbidden: this flow calls secret(), which reads the \
     workspace's secrets; saving or publishing it requires the permission \
     'workflow:use_secrets' (granted to workspace admins)";

/// The error of the three routes that write a flow's source: every
/// [`egret_core::Error`], plus a 403 that says which permission is missing
/// (`egret_core::Error::Forbidden`'s body is the bare word "forbidden").
#[derive(Debug)]
pub enum WriteError {
    Core(Error),
    /// The source calls `secret()` and the caller lacks [`WF_USE_SECRETS`].
    SecretsNotAllowed,
    /// `if_updated_at` no longer matches the draft (W7a spec §7.3): a 409
    /// with [`DRAFT_CHANGED_CODE`], so a client tells it from the other 409
    /// (a namespace and id another flow holds) without reading the prose.
    DraftChanged,
}

/// `ErrorBody.code` of [`WriteError::DraftChanged`].
pub const DRAFT_CHANGED_CODE: &str = "draft_changed";

impl From<Error> for WriteError {
    fn from(e: Error) -> Self {
        WriteError::Core(e)
    }
}

impl axum::response::IntoResponse for WriteError {
    fn into_response(self) -> axum::response::Response {
        match self {
            WriteError::Core(e) => e.into_response(),
            WriteError::SecretsNotAllowed => (
                StatusCode::FORBIDDEN,
                Json(egret_core::http::ErrorBody {
                    error: USE_SECRETS_REFUSAL.to_string(),
                    code: None,
                    details: None,
                }),
            )
                .into_response(),
            WriteError::DraftChanged => (
                StatusCode::CONFLICT,
                Json(egret_core::http::ErrorBody {
                    error: Error::Conflict(crate::repo::DRAFT_CHANGED.into()).to_string(),
                    code: Some(DRAFT_CHANGED_CODE.to_string()),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

/// [`WF_USE_SECRETS`] when `source` can call `secret()`
/// ([`crate::runners::secrets::source_uses_secret`]), through the one PDP
/// every other gate here uses. A source that cannot is not asked about.
///
/// **Any** save of such a source needs it, not only one that adds the call:
/// an edit elsewhere in a flow that already reads a secret (its `url`, its
/// `sql`) can redirect the value just as well.
async fn require_secret_use(
    st: &WorkflowState,
    ctx: &impl egret_core::authz::AuthTarget,
    source: &str,
) -> std::result::Result<(), WriteError> {
    if !crate::runners::secrets::source_uses_secret(source) {
        return Ok(());
    }
    match egret_core::authz::require(&*st.pdp, ctx, WF_USE_SECRETS).await {
        Ok(()) => Ok(()),
        Err(Error::Forbidden) => Err(WriteError::SecretsNotAllowed),
        Err(e) => Err(WriteError::Core(e)),
    }
}

/// Handler error type. No domain-specific failure mode of its own — every
/// arm below is already an [`egret_core::Error`], which carries the
/// canonical HTTP mapping. Same choice `egret-dataapi`'s `DataApiError`
/// makes, for the same reason.
pub type WorkflowError = Error;

/// Which of the workflow loops this deployment runs, from `config.workflow`
/// (`scheduler_enabled`, `worker_enabled`, `webhooks_enabled`). The trigger
/// routes echo them so the UI can say a trigger cannot fire here (W7e spec
/// §3.5). The deployment sets them once for every replica.
#[derive(Debug, Clone, Copy, Default)]
pub struct TriggerFlags {
    pub scheduler_enabled: bool,
    pub worker_enabled: bool,
    pub webhooks_enabled: bool,
}

/// State for [`management_router`].
#[derive(Clone)]
pub struct WorkflowState {
    /// Whole-branch review, critical finding 1: `create_flow`/`update_flow`
    /// need to run [`scoped_folder`]'s own query against `analytics.folders`
    /// directly, the same reason `DataApiState` carries a `db` field beside
    /// `EndpointStore` -- `folder_id` names a table this crate otherwise
    /// never touches, so there is no repository method to route the check
    /// through instead.
    pub db: egret_metastore::Db,
    pub repo: FlowRepo,
    /// The READ layer over `workflow.executions` / `workflow.task_runs`
    /// (W10 Task 3). A field beside `repo` rather than an `ExecutionRepo::new`
    /// per request, for the reason `repo` is one: the handler must not have to
    /// reach into `db` to build it, and `db` is documented above as being here
    /// for `analytics.folders` and nothing else. It writes nothing -- the
    /// writes stay in `worker::claim`, which holds the `FOR NO KEY UPDATE` this type
    /// deliberately does not.
    pub executions: ExecutionRepo,
    /// The READ side of `workflow.task_logs` (W11): `GET …/executions/{id}/logs`
    /// pages it. A field for the reason `executions` is one. The writes are
    /// the log writer's (`logs::spawn_writer`), never a route's.
    pub logs: LogRepo,
    /// The seam `publish` resolves every reference through — see
    /// [`crate::refs::WorkflowRefs`] for the real implementation and which
    /// `RefKind`s it can and cannot answer for today.
    pub refs: Arc<dyn WorkflowRefPort>,
    pub sessions: SessionService,
    pub workspaces: WorkspaceRepo,
    pub authz: Authorizer,
    pub pdp: Arc<dyn egret_core::authz::Pdp>,
    /// The append-only audit trail — the same sink every other management
    /// seam writes mutations to.
    pub audit: egret_audit::AuditSink,
    /// W5a: the platform half of the script-task gate publish runs
    /// (`workflow.plugin_configurations`, the default runner). The workspace
    /// half, `workflow_containers`, is read from `workspaces` per publish.
    pub scripts: crate::scripts::ScriptSettings,
    /// W9b Task 8: how long a namespace file upload's body may go without a
    /// byte arriving before the upload is refused with 408 --
    /// [`UPLOAD_IDLE_TIMEOUT`] in production; a field so a test can drive the
    /// refusal in milliseconds (fix round 1, I-2).
    pub upload_idle_timeout: std::time::Duration,
    /// W9b Task 8 re-review m-2: how long a namespace file upload's body may
    /// take in all before the upload is refused with 408 --
    /// [`UPLOAD_TOTAL_TIMEOUT`] (12 hours) in production; a field so a test
    /// can drive the refusal in milliseconds.
    pub upload_total_timeout: std::time::Duration,
    /// W9b Task 9 fix round 1, M-7: how long a namespace export's response
    /// body may take in all before it is aborted -- [`EXPORT_TOTAL_TIMEOUT`]
    /// (12 hours) in production; a field so a test can drive it in
    /// milliseconds.
    pub export_total_timeout: std::time::Duration,
    /// W7e: the loops this deployment runs, echoed by the trigger routes.
    pub trigger_flags: TriggerFlags,
    /// Package 7e #2/#3: how often the SSE follow streams re-poll the store --
    /// [`crate::http::follow::FOLLOW_POLL_INTERVAL`] (1 s) in production; a
    /// field so a test can drive the loop in milliseconds, exactly as
    /// [`Self::upload_idle_timeout`] does.
    pub follow_poll_interval: std::time::Duration,
}

impl FromRef<WorkflowState> for SessionService {
    fn from_ref(s: &WorkflowState) -> Self {
        s.sessions.clone()
    }
}
impl FromRef<WorkflowState> for WorkspaceRepo {
    fn from_ref(s: &WorkflowState) -> Self {
        s.workspaces.clone()
    }
}
impl FromRef<WorkflowState> for Authorizer {
    fn from_ref(s: &WorkflowState) -> Self {
        s.authz.clone()
    }
}

// ---------- DTOs ----------

/// A validation finding, over the wire. Mirrors [`Finding`] field for field;
/// a separate type only because `Finding::code` is `&'static str` and this
/// crate's DTOs derive `utoipa::ToSchema`, which `Finding` itself does not
/// (it is a `models`/`spec` type and must stay HTTP-agnostic, per this
/// crate's own module boundary — see `lib.rs`'s doc comment).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct FindingDto {
    pub code: String,
    pub message: String,
    pub path: String,
}

impl From<&Finding> for FindingDto {
    fn from(f: &Finding) -> Self {
        Self {
            code: f.code.to_string(),
            message: f.message.clone(),
            path: f.path.clone(),
        }
    }
}

/// A flow's validation report, over the wire. Errors block publish; warnings
/// do not — see [`ValidationReport`]'s own doc comment.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ValidationReportDto {
    pub errors: Vec<FindingDto>,
    pub warnings: Vec<FindingDto>,
}

impl From<&ValidationReport> for ValidationReportDto {
    fn from(r: &ValidationReport) -> Self {
        Self {
            errors: r.errors.iter().map(FindingDto::from).collect(),
            warnings: r.warnings.iter().map(FindingDto::from).collect(),
        }
    }
}

/// A flow draft, over the wire — everything `GET /flows/{id}` promises: the
/// source, the stored plan, and a validation report computed fresh from
/// `source` (see this module's doc comment on why it is never stored).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct FlowDto {
    pub id: Uuid,
    pub folder_id: Option<Uuid>,
    pub namespace: String,
    pub flow_id: String,
    pub source: String,
    #[schema(value_type = Object)]
    pub plan: serde_json::Value,
    pub state: String,
    pub live_version_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    /// The creator's display name: the profile name, else the email. Null
    /// when `created_by` is null or the user no longer exists (W7a spec §7.4).
    pub created_by_name: Option<String>,
    /// The flow's highest version number; null when it has none. Versions
    /// are snapshots to compare and restore: executions run the saved draft
    /// (W7a spec §4, §5.3).
    pub latest_version: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub validation: ValidationReportDto,
    /// Whether the caller may save, publish, run and delete this flow: they
    /// hold `workflow:manage` in this workspace. An editor opens read-only
    /// when this is false; every mutating route still checks for itself.
    // W7a spec §5.2. The PDP's answer to the check the mutating routes make.
    // `workflow:manage` is workspace-scoped, so `/auth/me` cannot say it.
    pub can_manage: bool,
    /// Whether this deployment runs the workflow worker
    /// (`workflow.worker_enabled`, `EGRET_WORKFLOW__WORKER_ENABLED`; off by
    /// default). **False: an execution is created and stays `RUNNING`, and
    /// nothing runs it until an administrator turns the worker on** (KI-013).
    /// The same flag the trigger routes echo ([`TriggerFlags`]).
    pub worker_enabled: bool,
    /// The flow's declared `concurrency` (limit + behavior); null when the
    /// flow declares none.
    pub concurrency: Option<crate::models::Concurrency>,
    /// Which part of egret owns this flow (`"dbt"`: the schedule of a dbt job), or null for a
    /// flow a person wrote. An owned flow is hidden from the flow list, search and export, can
    /// be read here, and refuses every change through this API with `409 flow_system_managed`.
    pub managed_by: Option<String>,
}

/// A flow draft as `GET /flows` lists it — no `source`/`plan`/`validation`:
/// re-parsing and re-validating every draft in the workspace on every list
/// call is the wrong cost to pay for a list view, and the list route was
/// never asked to answer "is this flow currently valid" (`GET /flows/{id}`
/// is).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct FlowListItemDto {
    pub id: Uuid,
    pub folder_id: Option<Uuid>,
    pub namespace: String,
    pub flow_id: String,
    pub state: String,
    pub live_version_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    /// The creator's display name: the profile name, else the email. Null
    /// when `created_by` is null or the user no longer exists (W7a spec §7.4).
    pub created_by_name: Option<String>,
    /// The flow's highest version number; null when it has none. Versions
    /// are snapshots to compare and restore: executions run the saved draft
    /// (W7a spec §4, §5.3).
    pub latest_version: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// When the flow was moved to the trash; null for a flow that is not in
    /// it (KI-119: `GET /flows?trashed=true` lists only these).
    pub deleted_at: Option<DateTime<Utc>>,
}

impl From<FlowRow> for FlowListItemDto {
    fn from(r: FlowRow) -> Self {
        Self {
            id: r.id,
            folder_id: r.folder_id,
            namespace: r.namespace,
            flow_id: r.flow_id,
            state: r.state,
            live_version_id: r.live_version_id,
            created_by: r.created_by,
            created_by_name: r.created_by_name,
            latest_version: r.latest_version,
            created_at: r.created_at,
            updated_at: r.updated_at,
            deleted_at: r.deleted_at,
        }
    }
}

/// A published version, over the wire.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct FlowVersionDto {
    pub id: Uuid,
    pub flow_id: Uuid,
    pub version: i32,
    #[schema(value_type = Object)]
    pub snapshot: serde_json::Value,
    pub note: String,
    pub created_by: Option<Uuid>,
    /// The publisher's display name: the profile name, else the email. Null
    /// when `created_by` is null or the user no longer exists (W7a spec §7.4).
    pub created_by_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl From<FlowVersionRow> for FlowVersionDto {
    fn from(r: FlowVersionRow) -> Self {
        Self {
            id: r.id,
            flow_id: r.flow_id,
            version: r.version,
            snapshot: r.snapshot,
            note: r.note,
            created_by: r.created_by,
            created_by_name: r.created_by_name,
            created_at: r.created_at,
        }
    }
}

/// `GET /flows`'s query parameters — folder, namespace, and state filters
/// (spec §10), each optional and each ANDed with the workspace predicate
/// [`FlowRepo::list`] itself carries. Never a way to reach another
/// workspace's flows: every filter narrows within `ctx.workspace_id`, and
/// there is no filter that widens past it.
#[derive(Debug, Deserialize)]
pub struct ListFlowsQuery {
    pub folder_id: Option<Uuid>,
    pub namespace: Option<String>,
    pub state: Option<String>,
    /// `true` lists the trash instead (KI-119): only the flows moved there,
    /// never mixed with the others.
    #[serde(default)]
    pub trashed: bool,
}

/// `POST /flows` body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CreateFlowRequest {
    /// The flow's YAML, byte for byte. `namespace`/`flow_id` are DERIVED from
    /// it (parsed, never accepted as separate body fields) so the stored
    /// identity can never disagree with what the YAML itself declares.
    pub source: String,
    pub folder_id: Option<Uuid>,
}

/// `PUT /flows/{id}` body — a full replace, following the route's verb: the
/// whole draft (source, and therefore its derived namespace/flow_id/plan) is
/// replaced by what is sent, and `folder_id` is set to exactly what is sent
/// (including `None`, which clears it).
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct UpdateFlowRequest {
    pub source: String,
    pub folder_id: Option<Uuid>,
    /// The draft's `updated_at` as the editor last read it (RFC 3339, the
    /// exact string `FlowDto.updated_at` carried -- microseconds included).
    /// When present and no longer the row's, the save is refused with 409
    /// and nothing is written; absent, the save is unconditional. Publishing
    /// also moves `updated_at`.
    #[serde(default)]
    pub if_updated_at: Option<DateTime<Utc>>,
}

/// `POST /flows/{id}/validate` body — the UNSAVED source being checked. See
/// this module's doc comment for why this is a body field and not simply
/// "validate the stored draft".
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ValidateFlowRequest {
    pub source: String,
}

/// `POST /flows/{id}/publish` body. Optional in the request (a bare `POST`
/// with no body publishes with an empty note), following
/// `PublishEndpointInput`'s own optionality in `egret-dataapi`.
#[derive(Debug, Deserialize, utoipa::ToSchema, Default)]
pub struct PublishFlowRequest {
    #[serde(default)]
    pub note: String,
}

/// Parse `source`, run [`validate_source`] and [`crate::spec::unrunnable`] against
/// this deployment's served set, and build the wire DTO for a stored draft
/// row. A parse failure here is a bug, not a caller error — `source`
/// only reaches storage after successfully parsing in [`create_flow`]/
/// [`update_flow`] — so it is mapped to `Error::Internal` rather than
/// `InvalidInput`, which would misattribute a storage-layer inconsistency to
/// the current request.
fn draft_dto(row: FlowRow, can_manage: bool, worker_enabled: bool) -> EgretResult<FlowDto> {
    let parsed = parse(&row.source).map_err(|e| {
        Error::Internal(anyhow::anyhow!(
            "stored draft {} no longer parses: {} (line {:?}, column {:?})",
            row.id,
            e.message,
            e.line,
            e.column
        ))
    })?;
    let mut report = validate_source(&row.source, &parsed);
    report
        .errors
        .extend(crate::spec::unrunnable(&parsed, crate::runtime::served()));
    Ok(FlowDto {
        id: row.id,
        folder_id: row.folder_id,
        namespace: row.namespace,
        flow_id: row.flow_id,
        source: row.source,
        plan: row.plan,
        state: row.state,
        live_version_id: row.live_version_id,
        created_by: row.created_by,
        created_by_name: row.created_by_name,
        latest_version: row.latest_version,
        created_at: row.created_at,
        updated_at: row.updated_at,
        validation: ValidationReportDto::from(&report),
        can_manage,
        worker_enabled,
        concurrency: parsed.concurrency,
        managed_by: row.managed_by,
    })
}

/// Parse `source` into `(Flow, plan JSON, namespace, flow_id)`, mapping a
/// syntax error to `Error::InvalidInput` with its line/column — the same
/// conversion `publish.rs` step 2 uses, reused here because `create`/
/// `update` need the identical shape of failure for the identical reason:
/// namespace/flow_id are `NOT NULL` columns, so a draft that does not even
/// parse cannot be stored at all.
fn parse_draft(source: &str) -> EgretResult<(String, String, serde_json::Value)> {
    let flow = parse(source).map_err(|e| {
        Error::InvalidInput(match (e.line, e.column) {
            (Some(l), Some(c)) => format!("{} (line {l}, column {c})", e.message),
            _ => e.message,
        })
    })?;
    // `egret.dbt` (and below it) is egret's own: a person who took a hidden flow's name would
    // make the job's schedule fail to sync.
    if crate::managed::is_reserved_namespace(&flow.namespace) {
        return Err(Error::InvalidInput(format!(
            "namespace `{}` is reserved for egret's own flows; use another namespace",
            flow.namespace
        )));
    }
    // A person's flow is never egret's hidden flow (its namespace is refused above), so a task
    // only that flow may hold is refused whatever the entry point: create, update, replace and
    // import all come through here.
    crate::managed::refuse_managed_only_tasks(&flow, false).map_err(Error::InvalidInput)?;
    let plan = serde_json::to_value(&flow)
        .map_err(|e| Error::Internal(anyhow::anyhow!("serializing parsed flow: {e}")))?;
    Ok((flow.namespace.clone(), flow.id.clone(), plan))
}

/// The `entity_type` a workflow flow's folder must carry. `analytics.folders`
/// is polymorphic by convention (0021/0113), free-form `text`, no `CHECK` --
/// so this is the ONE place the string is spelled, matching how
/// `egret-dataapi`'s `FOLDER_ENTITY_TYPE` and `egret-bi`'s per-type entries
/// (`'chart'`/`'dashboard'`/`'dataset'`) each pick their own resource noun.
pub const FOLDER_ENTITY_TYPE: &str = "flow";

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(anyhow::anyhow!("{e}"))
}

/// `folder_id` arrives in the request BODY (`CreateFlowRequest`/
/// `UpdateFlowRequest`), naming an object this crate does not otherwise
/// touch at all -- so nothing else on the path to `INSERT`/`UPDATE`
/// constrains it. Ported verbatim from `egret-dataapi`'s `scoped_folder`
/// (`crates/egret-dataapi/src/routes.rs`), which states the same hazard in
/// almost the same words:
///
/// Whole-branch review, CRITICAL finding 1, measured live before this fix:
/// `POST /flows` with a folder_id belonging to ANOTHER workspace answered
/// `201 Created` and stored it; the same request with a folder_id that
/// exists nowhere answered `500`. The only thing behind
/// `workflow.flows.folder_id` is a plain `REFERENCES analytics.folders(id)`
/// (migration 0132) -- migration 0128's exact shape, the one spec §8 names
/// as this programme's recorded failure, one column over. 201-versus-500 is
/// a free existence oracle for folder ids in every other workspace; an
/// unchecked workspace match lets a `workflow:manage` holder file a flow
/// into a folder that belongs to someone else's workspace outright.
///
/// `entity_type` is checked too, not only the workspace, for the identical
/// reason `scoped_folder`'s Data API original does: a workspace-local CHART
/// folder is a perfectly valid uuid here, and a flow filed into one
/// disappears from `GET /flows?folder_id=…` without ever erroring. The
/// wrong TYPE reads as `NotFound`, same as a foreign or nonexistent one: to
/// a flow author, a folder that cannot hold flows is a folder that does not
/// exist -- a distinguishable answer would turn this check into the same
/// kind of oracle it exists to close.
async fn scoped_folder(st: &WorkflowState, ws: Uuid, folder: Uuid) -> EgretResult<()> {
    let meta: Option<(Uuid, String)> =
        sqlx::query_as("SELECT workspace_id, entity_type FROM analytics.folders WHERE id = $1")
            .bind(folder)
            .fetch_optional(&st.db.pool)
            .await
            .map_err(db_err)?;
    match meta {
        Some((owner, etype)) if owner == ws && etype == FOLDER_ENTITY_TYPE => Ok(()),
        _ => Err(Error::NotFound("folder".into())),
    }
}

// ---------- Handlers ----------

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows",
    summary = "List flows",
    tag = "workflow",
    params(
        WorkspacePath,
        ("folder_id" = Option<Uuid>, Query, description = "List only flows in this folder"),
        ("namespace" = Option<String>, Query, description = "List only flows in this namespace"),
        ("state" = Option<String>, Query, description = "List only flows in this state (draft, live, disabled)"),
        ("trashed" = Option<bool>, Query, description = "`true` lists only the flows in the trash; absent or `false`, only the others"),
    ),
    responses(
        (status = 200, description = "Flow drafts in the workspace, newest first", body = Vec<FlowListItemDto>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_flows(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ListFlowsQuery>,
) -> EgretResult<Json<Vec<FlowListItemDto>>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let filter = ListFilter {
        folder_id: q.folder_id,
        namespace: q.namespace,
        state: q.state,
        trashed: q.trashed,
    };
    let rows = st.repo.list(ctx.workspace_id.0, &filter).await?;
    Ok(Json(rows.into_iter().map(FlowListItemDto::from).collect()))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows",
    summary = "Create flow",
    tag = "workflow",
    params(WorkspacePath),
    request_body = CreateFlowRequest,
    responses(
        (status = 201, description = "Draft created, with its validation report", body = FlowDto),
        (status = 400, description = "The YAML does not parse, or holds a task only egret's own flow of a dbt job may hold (`io.egret.dbt.RunJob`, or a `Subflow` into the `egret.dbt` namespace): `flow_system_managed`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace, or the flow calls secret() and the caller lacks workflow:use_secrets; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`); a folder the caller may not write to: `code: folder_write_required`", body = egret_core::http::ErrorBody),
        (status = 409, description = "A flow with this namespace and id already exists in the workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn create_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<CreateFlowRequest>,
) -> std::result::Result<(StatusCode, Json<FlowDto>), WriteError> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    let (namespace, flow_id, plan) = parse_draft(&body.source)?;
    require_secret_use(&st, &ctx, &body.source).await?;
    // Before the insert, so a refused reference never reaches its FK — and
    // so the answer is a 404 about the folder rather than a 500 about a
    // constraint (whole-branch review, critical finding 1).
    if let Some(folder_id) = body.folder_id {
        scoped_folder(&st, ctx.workspace_id.0, folder_id).await?;
        egret_core::authz::require_folder_write(&*st.pdp, &ctx, WF_MANAGE, folder_id).await?;
    }
    let created = st
        .repo
        .create(
            ctx.workspace_id.0,
            ctx.principal.user_id,
            &CreateFlowInput {
                namespace,
                flow_id,
                source: body.source,
                plan,
                folder_id: body.folder_id,
            },
        )
        .await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:create",
        "workflow_flow",
        Some(created.id.to_string()),
        serde_json::json!({
            "namespace": created.namespace,
            "flow_id": created.flow_id,
        }),
    ));
    // The caller just passed `workflow:manage` to get here.
    Ok((
        StatusCode::CREATED,
        Json(draft_dto(created, true, st.trigger_flags.worker_enabled)?),
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows/{id}",
    summary = "Get flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "The draft, with its validation report", body = FlowDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<Json<FlowDto>> {
    require_flow(&st, &ctx, id, WF_READ).await?;
    let row = st.repo.get(ctx.workspace_id.0, id).await?;
    // The check the mutating routes make, so the editor and the routes
    // cannot disagree about who may write.
    let can_manage = flow_caller_may_manage(&st, &ctx, &row).await?;
    Ok(Json(draft_dto(
        row,
        can_manage,
        st.trigger_flags.worker_enabled,
    )?))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/workflows/flows/{id}",
    summary = "Update flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    request_body = UpdateFlowRequest,
    responses(
        (status = 200, description = "Draft updated, with its validation report", body = FlowDto),
        (status = 400, description = "The YAML does not parse, or holds a task only egret's own flow of a dbt job may hold (`io.egret.dbt.RunJob`, or a `Subflow` into the `egret.dbt` namespace): `flow_system_managed`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace, or the flow calls secret() and the caller lacks workflow:use_secrets; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`); a folder the caller may not write to: `code: folder_write_required`", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 409, description = "Another flow already claims this namespace and id in the workspace, or `if_updated_at` was sent and the draft was changed since (`code` is `draft_changed`; the other conflict carries no code); nothing was written; or the flow is managed by egret (`managed_by` is set, as the flow of a dbt job schedule is): `code: flow_system_managed`, nothing is written", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Replace a flow's draft.
///
/// With `if_updated_at`, the save happens only if the draft is still the one the editor opened; otherwise it is refused with
/// 409 and nothing is written. Saving and publishing both move `updated_at`,
/// so after a publish the editor reads the draft again before saving.
//
// # `if_updated_at` (W7a spec §7.3) -- internal notes, not API text
//
// The comparison is inside the `UPDATE`'s own `WHERE` (`FlowRepo::update`),
// so two concurrent saves of the same draft cannot both pass: the second
// waits on the first's row lock, re-reads the row, no longer matches, and is
// refused with 409.
//
// The precondition means "nobody saved or published this draft since you
// read it" only because these are **every** writer of
// `workflow.flows.updated_at` (`grep -rn updated_at` over `crates/` and
// `migrations/`, 2026-10-10):
//
// * `FlowRepo::create` -- the `INSERT`, through the column's `DEFAULT now()`
//   (migration 0132);
// * `FlowRepo::update` -- this route, `updated_at = now()`;
// * `FlowRepo::set_live` -- publish (`POST /flows/{id}/publish`),
//   `updated_at = now()`.
//
// Writes to the row that do **not** move it: `FlowRepo::soft_delete`
// (`deleted_at` only; a trashed draft is not updatable anyway), and the
// `ON DELETE SET NULL` foreign keys on `folder_id` and `live_version_id`
// (migration 0132). No database trigger writes it.
async fn update_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Json(body): Json<UpdateFlowRequest>,
) -> std::result::Result<Json<FlowDto>, WriteError> {
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    refuse_managed(&st, &ctx, id).await?;
    let (namespace, flow_id, plan) = parse_draft(&body.source)?;
    require_secret_use(&st, &ctx, &body.source).await?;
    // Same containment as `create_flow`, and for the identical reason: a PUT
    // may repoint the flow at a different folder, so the reference has to
    // be checked before the write, not after.
    if let Some(folder_id) = body.folder_id {
        scoped_folder(&st, ctx.workspace_id.0, folder_id).await?;
        egret_core::authz::require_folder_write(&*st.pdp, &ctx, WF_MANAGE, folder_id).await?;
    }
    let updated = st
        .repo
        .update(
            ctx.workspace_id.0,
            id,
            ctx.principal.user_id,
            &UpdateFlowInput {
                namespace: Some(namespace),
                flow_id: Some(flow_id),
                source: Some(body.source),
                plan: Some(plan),
                folder_id: Some(body.folder_id),
                if_updated_at: body.if_updated_at,
            },
        )
        .await
        // The repo names a failed precondition with this crate's own constant
        // (`FlowRepo::update`, its only writer); it becomes the coded 409 here.
        .map_err(|e| match e {
            Error::Conflict(m) if m == crate::repo::DRAFT_CHANGED => WriteError::DraftChanged,
            e => WriteError::Core(e),
        })?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:update",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({
            "namespace": updated.namespace,
            "flow_id": updated.flow_id,
        }),
    ));
    // The caller just passed `workflow:manage` to get here.
    Ok(Json(draft_dto(
        updated,
        true,
        st.trigger_flags.worker_enabled,
    )?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/flows/{id}",
    summary = "Delete flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "Draft soft-deleted", body = Ack),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 409, description = "The flow is managed by egret (`managed_by` is set, as the flow of a dbt job schedule is): `code: flow_system_managed`, nothing is written", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn delete_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<Json<Ack>> {
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    refuse_managed(&st, &ctx, id).await?;
    st.repo.soft_delete(ctx.workspace_id.0, id).await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:delete",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({}),
    ));
    Ok(Json(Ack::ok()))
}

// ---------- Trash (KI-119) ----------
//
// `DELETE /flows/{id}` above moves a flow to the trash. These two are the ways
// out of it: back to the flow list, or gone for good, which frees the
// `(namespace, flow_id)` the trashed row still holds. Both gate on
// `workflow:manage`, as delete does, and both are audited, as delete is.

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/{id}/restore",
    summary = "Restore flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "Flow restored from the trash, with its source, state and versions; its schedules start at their next tick", body = FlowDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 409, description = "The flow is not in the trash; or the flow is managed by egret (`managed_by` is set, as the flow of a dbt job schedule is): `code: flow_system_managed`, nothing is written", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn restore_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<Json<FlowDto>> {
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    refuse_managed(&st, &ctx, id).await?;
    let restored = st.repo.restore(ctx.workspace_id.0, id).await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:restore",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({
            "namespace": restored.namespace,
            "flow_id": restored.flow_id,
        }),
    ));
    // The caller just passed `workflow:manage` to get here.
    Ok(Json(draft_dto(
        restored,
        true,
        st.trigger_flags.worker_enabled,
    )?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/flows/{id}/permanent",
    summary = "Permanently delete a flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "A flow in the trash deleted permanently, with its versions and trigger state; its namespace and id are free again. Its executions are kept", body = Ack),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 409, description = "The flow is not in the trash; move it there first; or the flow is managed by egret (`managed_by` is set, as the flow of a dbt job schedule is): `code: flow_system_managed`, nothing is written", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn purge_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<Json<Ack>> {
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    refuse_managed(&st, &ctx, id).await?;
    let gone = st.repo.purge(ctx.workspace_id.0, id).await?;
    // The names go in the detail: the row is gone, and the trail is the only
    // record left of which flow this id was.
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:purge",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({
            "namespace": gone.namespace,
            "flow_id": gone.flow_id,
            "deleted_at": gone.deleted_at,
        }),
    ));
    Ok(Json(Ack::ok()))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/{id}/validate",
    summary = "Validate flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id — scopes the request to this workspace, but the YAML checked is the request body, not the stored draft"),
    ),
    request_body = ValidateFlowRequest,
    responses(
        (status = 200, description = "The validation report — never blocks on errors, since this route is called on unsaved edits", body = ValidationReportDto),
        (status = 400, description = "The YAML does not parse", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn validate_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Json(body): Json<ValidateFlowRequest>,
) -> EgretResult<Json<ValidationReportDto>> {
    // `:manage`, not `:read` -- an authoring action, exactly like
    // `data_api_endpoint:manage` gating `POST .../validate` in `egret-dataapi`.
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    // Containment only: `id` must name a flow in this workspace, but nothing
    // about IT is read below -- the source checked is the body's, per this
    // module's doc comment.
    let _ = st.repo.get(ctx.workspace_id.0, id).await?;
    Ok(Json(validate_flow_source(&body.source)?))
}

/// The report both validate routes answer for `source`: parse (a YAML that
/// does not parse is a 400 whose message carries the line and column), then
/// [`validate_source`] (which carries the key census: an unknown property is an
/// error, a key Kestra accepts and egret ignores a `not_honoured` warning),
/// plus [`crate::spec::unrunnable`] against this deployment's served set.
/// Writes nothing.
fn validate_flow_source(source: &str) -> EgretResult<ValidationReportDto> {
    let flow = parse_unsaved(source)?;
    let mut report = validate_source(source, &flow);
    report
        .errors
        .extend(crate::spec::unrunnable(&flow, crate::runtime::served()));
    Ok(ValidationReportDto::from(&report))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/validate",
    summary = "Validate an unsaved flow",
    tag = "workflow",
    params(WorkspacePath),
    request_body = ValidateFlowRequest,
    responses(
        (status = 200, description = "The validation report of a source that belongs to no saved flow yet (the create page). The same report `POST /flows/{id}/validate` gives for the same source; nothing is written", body = ValidationReportDto),
        (status = 400, description = "The YAML does not parse; the message carries the line and column", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn validate_unsaved_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<ValidateFlowRequest>,
) -> EgretResult<Json<ValidationReportDto>> {
    // `:manage`, as the by-id route: validating is an authoring action.
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    Ok(Json(validate_flow_source(&body.source)?))
}

/// `POST /flows/validate/{task,trigger}`'s answer -- Kestra's
/// `ValidateConstraintViolation` (`constraints`: null when the fragment is
/// clean, else the violations as one string) plus egret's structured findings,
/// with paths relative to the fragment itself.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ValidateFragmentDto {
    /// Null when the fragment has no error; otherwise one line per error.
    pub constraints: Option<String>,
    pub errors: Vec<FindingDto>,
    pub warnings: Vec<FindingDto>,
}

/// Validate one task (`section` = `tasks`) or trigger (`triggers`) fragment by
/// wrapping it in a synthetic flow, running [`validate_flow_source`], and
/// keeping only the findings at the fragment's own path (so scaffolding
/// findings about the synthetic flow never reach the caller). A fragment that
/// does not parse is a constraint, not an HTTP error: the route is called on
/// unsaved edits.
fn validate_fragment(
    section: &str,
    fragment: &serde_json::Value,
) -> EgretResult<ValidateFragmentDto> {
    let refuse = |message: String| ValidateFragmentDto {
        constraints: Some(message.clone()),
        errors: vec![FindingDto {
            code: "invalid_fragment".to_string(),
            message,
            path: String::new(),
        }],
        warnings: vec![],
    };
    let Some(id) = fragment.get("id").and_then(|v| v.as_str()) else {
        return Ok(refuse("the fragment needs a string `id`".to_string()));
    };
    let mut flow = serde_json::json!({
        "id": "fragment",
        "namespace": "validate",
        "tasks": [{ "id": "scaffold", "type": "io.kestra.plugin.core.log.Log", "message": "x" }],
    });
    flow[section] = serde_json::json!([fragment]);
    let report = match validate_flow_source(&flow.to_string()) {
        Ok(r) => r,
        Err(Error::InvalidInput(m)) => return Ok(refuse(m)),
        Err(e) => return Err(e),
    };
    let prefix = format!("{section}.{id}");
    let keep = |list: Vec<FindingDto>| -> Vec<FindingDto> {
        list.into_iter()
            .filter_map(|mut f| {
                let rest = f.path.strip_prefix(&prefix)?;
                if !(rest.is_empty() || rest.starts_with('.') || rest.starts_with('[')) {
                    return None;
                }
                f.path = rest.trim_start_matches('.').to_string();
                Some(f)
            })
            .collect()
    };
    let errors = keep(report.errors);
    let constraints = (!errors.is_empty()).then(|| {
        errors
            .iter()
            .map(|f| {
                if f.path.is_empty() {
                    f.message.clone()
                } else {
                    format!("{}: {}", f.path, f.message)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    Ok(ValidateFragmentDto {
        constraints,
        errors,
        warnings: keep(report.warnings),
    })
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/validate/task",
    summary = "Validate a flow task",
    tag = "workflow",
    operation_id = "validate_flow_task",
    params(WorkspacePath),
    request_body(content = serde_json::Value, description = "One task, as the JSON object that would sit under a flow's `tasks:`"),
    responses(
        (status = 200, description = "Kestra's `validate/task` shape. **Always 200**, valid or not: `constraints` is null for a clean task, else the violations; `errors`/`warnings` are the structured findings at the task's own path (relative to it). A body that is not a task (no `id`, unknown `type`) is a constraint too. Nothing is stored", body = ValidateFragmentDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn validate_flow_task(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<serde_json::Value>,
) -> EgretResult<Json<ValidateFragmentDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    Ok(Json(validate_fragment("tasks", &body)?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/validate/trigger",
    summary = "Validate a flow trigger",
    tag = "workflow",
    operation_id = "validate_flow_trigger",
    params(WorkspacePath),
    request_body(content = serde_json::Value, description = "One trigger, as the JSON object that would sit under a flow's `triggers:`"),
    responses(
        (status = 200, description = "Kestra's `validate/trigger` shape. **Always 200**, valid or not: `constraints` is null for a clean trigger, else the violations; `errors`/`warnings` are the structured findings at the trigger's own path (relative to it). Nothing is stored", body = ValidateFragmentDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn validate_flow_trigger(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<serde_json::Value>,
) -> EgretResult<Json<ValidateFragmentDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    // The trigger is validated in isolation: checks that need the surrounding
    // flow (e.g. a trigger's `inputs:` against the flow's declared inputs) are
    // not run, as Kestra's endpoint has no flow context either. Documented for
    // users in the flow-API docs follow-up (#19 Task 7).
    Ok(Json(validate_fragment("triggers", &body)?))
}

/// A zip of flow sources, one STORED entry per `(name, source)`, as the
/// `flows.zip` attachment Kestra's export answers with. The archive is built
/// in memory (like Kestra's `byte[]`): a flow source is YAML text.
async fn flows_zip(
    entries: Vec<(String, String)>,
) -> EgretResult<([(header::HeaderName, &'static str); 2], Vec<u8>)> {
    use crate::storage::nsfiles::zip::ZipWriter;
    let io = |e: std::io::Error| Error::Internal(anyhow::anyhow!("flow export zip: {e}"));
    let mut w = ZipWriter::new(Vec::new());
    let now = Utc::now();
    for (name, source) in &entries {
        let size = source.len() as u64;
        let crc = w
            .checksum(name, &mut source.as_bytes(), size)
            .await
            .map_err(io)?;
        w.add(name, &mut source.as_bytes(), now, size, crc)
            .await
            .map_err(io)?;
    }
    let bytes = w.finish().await.map_err(io)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"flows.zip\"",
            ),
        ],
        bytes,
    ))
}

/// The zip archive an export route returns: a binary download, not an array of
/// integers (which is what `Vec<u8>` renders as in the openapi schema).
pub struct ZipBytes;

impl utoipa::PartialSchema for ZipBytes {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}

impl utoipa::ToSchema for ZipBytes {}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows/export/by-query",
    summary = "Export flows matching a filter",
    tag = "workflow",
    operation_id = "export_flows_by_query",
    params(
        WorkspacePath,
        ("folder_id" = Option<Uuid>, Query, description = "Export only flows in this folder"),
        ("namespace" = Option<String>, Query, description = "Export only flows in this namespace"),
        ("state" = Option<String>, Query, description = "Export only flows in this state (draft, live, disabled)"),
        ("trashed" = Option<bool>, Query, description = "`true` exports only the flows in the trash; absent or `false`, only the others"),
    ),
    responses(
        (status = 200, description = "A zip of the matching flows' DRAFT sources (what `GET /flows/{id}` returns as `source`), one entry per flow named `{namespace}-{flow_id}.yml` (Kestra's by-query layout). No match is a valid empty archive. `Content-Type: application/zip`, `Content-Disposition: attachment; filename=\"flows.zip\"`", content_type = "application/zip", body = ZipBytes),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn export_flows_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ListFlowsQuery>,
) -> EgretResult<impl axum::response::IntoResponse> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let filter = ListFilter {
        folder_id: q.folder_id,
        namespace: q.namespace,
        state: q.state,
        trashed: q.trashed,
    };
    let rows = st.repo.list(ctx.workspace_id.0, &filter).await?;
    flows_zip(
        rows.into_iter()
            .map(|r| (format!("{}-{}.yml", r.namespace, r.flow_id), r.source))
            .collect(),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/export/by-ids",
    summary = "Export flows by IDs",
    tag = "workflow",
    operation_id = "export_flows_by_ids",
    params(WorkspacePath),
    request_body(content = Vec<Uuid>, description = "The ids of the flows to export (a repeated id is exported once)"),
    responses(
        (status = 200, description = "A zip of the named flows' DRAFT sources, one entry per flow named `{namespace}.{flow_id}.yaml` (Kestra's by-ids layout). `Content-Type: application/zip`, `Content-Disposition: attachment; filename=\"flows.zip\"`", content_type = "application/zip", body = ZipBytes),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission (on the workspace, or on one of the flows), or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "An id names no flow in this workspace; nothing is exported (a flow managed by egret, as the flow of a dbt job schedule is, answers the same)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn export_flows_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(ids): Json<Vec<Uuid>>,
) -> EgretResult<impl axum::response::IntoResponse> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        let (obj, row) = flow_ref(&st, &ctx, id, WF_READ).await?;
        require_object(&*st.pdp, &ctx, WF_READ, obj).await?;
        // The hidden flow of a dbt job is listed nowhere and exported nowhere.
        if row.managed_by.is_some() {
            return Err(Error::NotFound("flow".into()));
        }
        entries.push((
            format!("{}.{}.yaml", row.namespace, row.flow_id),
            row.source,
        ));
    }
    flows_zip(entries).await
}

// ---------- Search in source + replace (#19 Task 5) ----------
//
// Kestra's `FlowController` `GET /source` and `POST /source/replace/{preview,
// apply}`. Sources are the DRAFT text of each flow of the workspace (trash
// excluded). Differences from Kestra, all deliberate:
//
// * the replace APPLY writes each rewritten source as a DRAFT update
//   (`FlowRepo::update`), never a publish -- egret's only version-writer is
//   publish -- and is ALL-OR-NOTHING (7f `bulk_apply`): a flow that would not
//   parse after the replacement, a source the caller may not save, or an id
//   without a match refuses the whole call with a 400 naming each id. Kestra
//   instead answers 200 with per-flow `skipped` reasons;
// * ids are egret UUIDs, and the scope is either an id set or the list filter;
// * `/source/replace/line` (single-match replace) is below;
// * `scope` (`ALL | TASKS | TRIGGERS | INPUTS`) limits the search AND every
//   replace to one top-level YAML block, and the search pages (`page` from 1,
//   `size` default 10; `total` is the match count before paging), both as in
//   Kestra's `SourceSearchMatcher`.

/// The part of a flow's source a search or replace looks at (Kestra's
/// `SourceSearchScope`): the top-level `tasks:` / `triggers:` / `inputs:`
/// block, key line included, up to the next top-level key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum SourceScope {
    #[default]
    All,
    Tasks,
    Triggers,
    Inputs,
}

impl SourceScope {
    fn key(self) -> Option<&'static str> {
        match self {
            SourceScope::All => None,
            SourceScope::Tasks => Some("tasks"),
            SourceScope::Triggers => Some("triggers"),
            SourceScope::Inputs => Some("inputs"),
        }
    }

    /// The scope's lines as a 0-based half-open range (`split('\n')` lines, as
    /// Kestra counts them), `None` when the source has no such block.
    fn line_range(self, src: &str) -> Option<(usize, usize)> {
        let total = src.split('\n').count();
        let Some(key) = self.key() else {
            return Some((0, total));
        };
        let is_top_level_key = |l: &str| {
            l.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && l.split_once(':').is_some_and(|(k, _)| {
                    k.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                })
        };
        let mut start = None;
        for (i, l) in src.split('\n').enumerate() {
            match start {
                None if is_top_level_key(l) && l.starts_with(&format!("{key}:")) => {
                    start = Some(i);
                }
                Some(s) if is_top_level_key(l) => return Some((s, i)),
                _ => {}
            }
        }
        start.map(|s| (s, total))
    }

    /// The scope as a byte range of `src` (the last line without its `\n`).
    fn byte_range(self, src: &str) -> Option<std::ops::Range<usize>> {
        let (s, e) = self.line_range(src)?;
        if s >= e {
            return None;
        }
        let mut offsets = Vec::new();
        let mut at = 0;
        for l in src.split('\n') {
            offsets.push((at, at + l.len()));
            at += l.len() + 1;
        }
        Some(offsets[s].0..offsets[e - 1].1)
    }

    /// Whether the 1-based `line` of `src` is inside the scope.
    fn contains_line(self, src: &str, line: usize) -> bool {
        self.line_range(src)
            .is_some_and(|(s, e)| line > s && line <= e)
    }
}

/// How the search text is matched. Shared by both replace calls.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct SourceMatchOptions {
    /// The text (or, with `regex`, the pattern) to look for.
    pub query: String,
    #[serde(default, alias = "caseSensitive")]
    pub case_sensitive: bool,
    #[serde(default, alias = "wholeWord")]
    pub whole_word: bool,
    /// Treat `query` as a regular expression (and `$1`-style references in a
    /// replacement as capture groups).
    #[serde(default)]
    pub regex: bool,
}

impl SourceMatchOptions {
    fn matcher(&self) -> EgretResult<regex::Regex> {
        if self.query.is_empty() {
            return Err(Error::InvalidInput("query must not be empty".into()));
        }
        let mut pat = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        if self.whole_word {
            pat = format!(r"\b(?:{pat})\b");
        }
        regex::RegexBuilder::new(&pat)
            .case_insensitive(!self.case_sensitive)
            .size_limit(1 << 20)
            .build()
            .map_err(|e| Error::InvalidInput(format!("invalid pattern: {e}")))
    }
}

/// `GET /flows/source` query.
#[derive(Debug, Deserialize)]
pub struct SourceSearchQuery {
    pub q: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub regex: bool,
    pub folder_id: Option<Uuid>,
    pub namespace: Option<String>,
    pub state: Option<String>,
    /// Only look inside this top-level block (default `ALL`).
    #[serde(default)]
    pub scope: SourceScope,
    /// 1-based page of the matching flows (default 1).
    #[serde(default = "search_page_default")]
    pub page: usize,
    /// Flows per page (default 10).
    #[serde(default = "search_size_default")]
    pub size: usize,
}

fn search_page_default() -> usize {
    1
}

fn search_size_default() -> usize {
    10
}

/// Most flows per search page.
const MAX_SEARCH_PAGE_SIZE: usize = 500;

/// One occurrence in a flow's source.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceMatch {
    /// 1-based line.
    pub line: usize,
    /// 1-based column of the first character of the match.
    pub column: usize,
    /// The matched text.
    pub text: String,
    /// The whole line it sits on.
    pub line_text: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceSearchResult {
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
    pub matches: Vec<SourceMatch>,
    /// Whether the caller may edit this flow (`workflow:manage` on it).
    pub editable: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceSearchResponse {
    /// The requested page of matching flows.
    pub results: Vec<SourceSearchResult>,
    /// Matching flows in all, before paging.
    pub total: usize,
}

/// Most matches reported per flow.
const MAX_MATCHES_PER_FLOW: usize = 100;

fn source_matches(re: &regex::Regex, source: &str, scope: SourceScope) -> Vec<SourceMatch> {
    let mut out = Vec::new();
    let Some((from, to)) = scope.line_range(source) else {
        return out;
    };
    for (i, line) in source.lines().enumerate() {
        if i < from || i >= to {
            continue;
        }
        for m in re.find_iter(line) {
            if m.as_str().is_empty() {
                continue;
            }
            out.push(SourceMatch {
                line: i + 1,
                column: line[..m.start()].chars().count() + 1,
                text: m.as_str().to_string(),
                line_text: line.to_string(),
            });
            if out.len() >= MAX_MATCHES_PER_FLOW {
                return out;
            }
        }
    }
    out
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows/source",
    summary = "Search flow sources",
    tag = "workflow",
    operation_id = "search_flow_sources",
    params(
        WorkspacePath,
        ("q" = String, Query, description = "The text (or pattern, with `regex`) to look for in the flows' DRAFT sources"),
        ("case_sensitive" = Option<bool>, Query, description = "Match case (default: no)"),
        ("whole_word" = Option<bool>, Query, description = "Match whole words only"),
        ("regex" = Option<bool>, Query, description = "Treat `q` as a regular expression"),
        ("folder_id" = Option<Uuid>, Query, description = "Only flows in this folder"),
        ("namespace" = Option<String>, Query, description = "Only flows in this namespace"),
        ("state" = Option<String>, Query, description = "Only flows in this state (draft, live, disabled)"),
        ("scope" = Option<SourceScope>, Query, description = "Only look inside this top-level block: ALL (default), TASKS, TRIGGERS or INPUTS"),
        ("page" = Option<usize>, Query, description = "1-based page (default 1)"),
        ("size" = Option<usize>, Query, description = "Flows per page (default 10, at most 500)"),
    ),
    responses(
        (status = 200, description = "One page of the flows (outside the trash) whose draft source matches, each with its matching lines and whether the caller may edit it; `total` counts every matching flow. Read-only.", body = SourceSearchResponse),
        (status = 400, description = "`q` is empty, or not a valid pattern", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn search_flow_sources(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<SourceSearchQuery>,
) -> EgretResult<Json<SourceSearchResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let re = SourceMatchOptions {
        query: q.q,
        case_sensitive: q.case_sensitive,
        whole_word: q.whole_word,
        regex: q.regex,
    }
    .matcher()?;
    let rows = st
        .repo
        .list(
            ctx.workspace_id.0,
            &ListFilter {
                folder_id: q.folder_id,
                namespace: q.namespace,
                state: q.state,
                trashed: false,
            },
        )
        .await?;
    if q.page == 0 || q.size == 0 || q.size > MAX_SEARCH_PAGE_SIZE {
        return Err(Error::InvalidInput(format!(
            "page must be at least 1 and size between 1 and {MAX_SEARCH_PAGE_SIZE}"
        )));
    }
    let hits: Vec<_> = rows
        .into_iter()
        .filter_map(|r| {
            let matches = source_matches(&re, &r.source, q.scope);
            (!matches.is_empty()).then_some((r, matches))
        })
        .collect();
    let total = hits.len();
    let mut results = Vec::new();
    for (r, matches) in hits
        .into_iter()
        .skip((q.page - 1).saturating_mul(q.size))
        .take(q.size)
    {
        let editable = flow_caller_may_manage(&st, &ctx, &r).await?;
        results.push(SourceSearchResult {
            id: r.id,
            namespace: r.namespace,
            flow_id: r.flow_id,
            matches,
            editable,
        });
    }
    Ok(Json(SourceSearchResponse { results, total }))
}

/// `POST /flows/source/replace/{preview,apply}` body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SourceReplaceRequest {
    #[serde(flatten)]
    pub options: SourceMatchOptions,
    /// What replaces each match (`$1`-style groups with `regex`).
    pub replacement: String,
    /// The flows to rewrite (at most 1000). Absent: every flow the filter
    /// below selects that has a match.
    pub ids: Option<Vec<Uuid>>,
    pub folder_id: Option<Uuid>,
    pub namespace: Option<String>,
    pub state: Option<String>,
    /// Only replace inside this top-level block (default `ALL`).
    #[serde(default)]
    pub scope: SourceScope,
}

/// `src` with every match inside `scope` replaced; the rest is kept byte for
/// byte. `src` unchanged when it has no such block.
fn replace_source(
    re: &regex::Regex,
    opts: &SourceMatchOptions,
    scope: SourceScope,
    src: &str,
    with: &str,
) -> String {
    let Some(range) = scope.byte_range(src) else {
        return src.to_string();
    };
    let part = &src[range.clone()];
    let new = if opts.regex {
        re.replace_all(part, with)
    } else {
        re.replace_all(part, regex::NoExpand(with))
    };
    format!("{}{}{}", &src[..range.start], new, &src[range.end..])
}

/// Number of matches inside `scope`.
fn scoped_match_count(re: &regex::Regex, scope: SourceScope, src: &str) -> usize {
    scope
        .byte_range(src)
        .map_or(0, |r| re.find_iter(&src[r]).count())
}

/// The ids a replace call targets: the given set, or the matching flows of the
/// filter.
async fn replace_scope(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    re: &regex::Regex,
    body: &SourceReplaceRequest,
) -> EgretResult<Vec<Uuid>> {
    if let Some(ids) = &body.ids {
        let mut seen = std::collections::HashSet::new();
        return Ok(ids.iter().copied().filter(|i| seen.insert(*i)).collect());
    }
    let rows = st
        .repo
        .list(
            ctx.workspace_id.0,
            &ListFilter {
                folder_id: body.folder_id,
                namespace: body.namespace.clone(),
                state: body.state.clone(),
                trashed: false,
            },
        )
        .await?;
    Ok(rows
        .into_iter()
        .filter(|r| scoped_match_count(re, body.scope, &r.source) > 0)
        .map(|r| r.id)
        .collect())
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceReplacePreviewItem {
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
    /// Number of matches that would be replaced.
    pub replacements: usize,
    /// The draft source now.
    pub before: String,
    /// The draft source after the replacement.
    pub after: String,
    /// `null` when `after` is a valid flow; else why the apply would refuse it.
    pub error: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceReplacePreviewResponse {
    pub changes: Vec<SourceReplacePreviewItem>,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/source/replace/preview",
    summary = "Preview a flow source replace",
    tag = "workflow",
    operation_id = "preview_flow_source_replace",
    params(WorkspacePath),
    request_body = SourceReplaceRequest,
    responses(
        (status = 200, description = "What the apply would write, per flow with a match: the source before and after and whether `after` is still a valid flow. Nothing is written.", body = SourceReplacePreviewResponse),
        (status = 400, description = "`query` is empty or not a valid pattern, or more than 1000 ids", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "An id names no flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn preview_flow_source_replace(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<SourceReplaceRequest>,
) -> EgretResult<Json<SourceReplacePreviewResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let re = body.options.matcher()?;
    let ids = replace_scope(&st, &ctx, &re, &body).await?;
    if ids.len() > bulk::MAX_BULK {
        return Err(Error::InvalidInput(format!(
            "too_many: at most {} ids per call",
            bulk::MAX_BULK
        )));
    }
    let mut changes = Vec::new();
    for id in ids {
        let (obj, row) = flow_ref(&st, &ctx, id, WF_READ).await?;
        require_object(&*st.pdp, &ctx, WF_READ, obj).await?;
        let replacements = scoped_match_count(&re, body.scope, &row.source);
        if replacements == 0 {
            continue;
        }
        let after = replace_source(
            &re,
            &body.options,
            body.scope,
            &row.source,
            &body.replacement,
        );
        let error = parse_draft(&after).err().map(|e| e.to_string());
        changes.push(SourceReplacePreviewItem {
            id,
            namespace: row.namespace,
            flow_id: row.flow_id,
            replacements,
            before: row.source,
            after,
            error,
        });
    }
    Ok(Json(SourceReplacePreviewResponse { changes }))
}

/// How a replace call rewrites one flow's source: `None` when there is nothing
/// to replace (no match, or none at the requested line/column).
type Rewrite<'a> = dyn Fn(&str) -> Option<String> + Sync + 'a;

/// Every match of the call.
fn rewrite_all<'a>(
    re: &'a regex::Regex,
    body: &'a SourceReplaceRequest,
) -> impl Fn(&str) -> Option<String> + Sync + 'a {
    move |src| {
        (scoped_match_count(re, body.scope, src) > 0)
            .then(|| replace_source(re, &body.options, body.scope, src, &body.replacement))
    }
}

/// Only the match that starts at `line` (1-based) and `column` (1-based, in
/// characters -- the `SourceMatch` convention), matched line by line like the
/// search. Everything else, line endings included, is kept byte for byte.
fn replace_source_at(
    re: &regex::Regex,
    opts: &SourceMatchOptions,
    scope: SourceScope,
    src: &str,
    with: &str,
    line: usize,
    column: usize,
) -> Option<String> {
    if !scope.contains_line(src, line) {
        return None;
    }
    let (start, raw) = src
        .split_inclusive('\n')
        .scan(0usize, |off, l| {
            let at = *off;
            *off += l.len();
            Some((at, l))
        })
        .nth(line.checked_sub(1)?)?;
    let text = raw.trim_end_matches(['\n', '\r']);
    let caps = re.captures_iter(text).find(|c| {
        let m = c.get(0).expect("group 0");
        !m.as_str().is_empty() && text[..m.start()].chars().count() + 1 == column
    })?;
    let m = caps.get(0).expect("group 0");
    let mut rep = String::new();
    if opts.regex {
        caps.expand(with, &mut rep);
    } else {
        rep.push_str(with);
    }
    let mut out = String::with_capacity(src.len() + rep.len());
    out.push_str(&src[..start + m.start()]);
    out.push_str(&rep);
    out.push_str(&src[start + m.end()..]);
    Some(out)
}

/// Read-only: may this flow be rewritten, and is the result a flow.
async fn replace_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    rewrite: &Rewrite<'_>,
    id: Uuid,
) -> std::result::Result<(), bulk::Invalid> {
    let (obj, row) = match flow_ref(st, ctx, id, WF_MANAGE).await {
        Ok(r) => r,
        Err(Error::NotFound(_)) => return Err(invalid_id(id, "not found")),
        Err(_) => return Err(invalid_id(id, "could not be checked")),
    };
    if require_object(&*st.pdp, ctx, WF_MANAGE, obj).await.is_err() {
        return Err(invalid_id(id, "not yours to manage"));
    }
    if row.deleted_at.is_some() {
        return Err(invalid_id(id, "in the trash"));
    }
    if row.managed_by.is_some() {
        return Err(invalid_id(
            id,
            "managed by egret: change it from its dbt job",
        ));
    }
    let Some(after) = rewrite(&row.source) else {
        return Err(invalid_id(id, "no match"));
    };
    let (namespace, flow_id, _) = parse_draft(&after)
        .map_err(|e| invalid_id(id, &format!("invalid flow after replace: {e}")))?;
    if (namespace.as_str(), flow_id.as_str()) != (row.namespace.as_str(), row.flow_id.as_str()) {
        match st
            .repo
            .find_in_workspace(ctx.workspace_id.0, &namespace, &flow_id)
            .await
        {
            Ok(None) => {}
            Ok(Some(_)) => {
                return Err(invalid_id(
                    id,
                    "the new namespace and id belong to another flow",
                ))
            }
            Err(_) => return Err(invalid_id(id, "could not be checked")),
        }
    }
    if require_secret_use(st, ctx, &after).await.is_err() {
        return Err(invalid_id(id, "uses secret() without workflow:use_secrets"));
    }
    Ok(())
}

/// The write and its audit for one flow. The caller has run [`replace_check`].
async fn replace_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    rewrite: &Rewrite<'_>,
    id: Uuid,
) -> EgretResult<()> {
    let ws = ctx.workspace_id.0;
    let row = st.repo.get(ws, id).await?;
    if row.managed_by.is_some() {
        return Err(Error::Conflict(crate::repo::FLOW_SYSTEM_MANAGED.into()));
    }
    let source = rewrite(&row.source)
        .ok_or_else(|| Error::InvalidInput("the source no longer has the match".into()))?;
    let (namespace, flow_id, plan) = parse_draft(&source)?;
    // DRAFT only (no publish); refused with a 409 if the draft moved since read.
    let updated = st
        .repo
        .update(
            ws,
            id,
            ctx.principal.user_id,
            &UpdateFlowInput {
                namespace: Some(namespace),
                flow_id: Some(flow_id),
                source: Some(source),
                plan: Some(plan),
                folder_id: None,
                if_updated_at: Some(row.updated_at),
            },
        )
        .await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_flow:update",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({
            "namespace": updated.namespace,
            "flow_id": updated.flow_id,
            "source_replace": true,
        }),
    ));
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/source/replace",
    summary = "Replace text across flow sources",
    tag = "workflow",
    operation_id = "apply_flow_source_replace",
    params(WorkspacePath),
    request_body = SourceReplaceRequest,
    responses(
        (status = 200, description = "Every targeted flow's draft source was rewritten (`count` flows). DRAFTS only: nothing is published, so a published version keeps running until the flow is published again.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (more than 1000 ids), an invalid query, or an `invalids` list naming every id that is missing, trashed, not yours to manage, has no match, or would not be a valid flow after the replacement. A divergence from Kestra, which skips such flows with a reason.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn apply_flow_source_replace(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<SourceReplaceRequest>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.as_ref().map_or(0, Vec::len)).await?;
    let re = body.options.matcher()?;
    let ids = replace_scope(&st, &ctx, &re, &body).await?;
    bulk_gate(&st, &ctx, ids.len()).await?;
    let rewrite = rewrite_all(&re, &body);
    Ok(bulk::bulk_apply(
        ids,
        |id| replace_check(&st, &ctx, &rewrite, id),
        |id| replace_apply(&st, &ctx, &rewrite, id),
    )
    .await?)
}

/// `POST /flows/source/replace/line` body: Kestra's `FlowController` shape.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SourceReplaceLineRequest {
    #[serde(flatten)]
    pub options: SourceMatchOptions,
    /// What replaces the match (`$1`-style groups with `regex`).
    pub replacement: String,
    /// The flow's namespace.
    pub namespace: String,
    /// The flow's id (its `id:` in the source, not the egret UUID).
    pub id: String,
    /// 1-based line of the match (min 1).
    pub line: usize,
    /// 1-based column of the first character of the match, the same
    /// convention as `SourceMatch.column`. Kestra's is 0-based.
    pub column: usize,
    /// Only a match inside this top-level block counts (default `ALL`).
    #[serde(default)]
    pub scope: SourceScope,
}

/// Why the single replace did not happen.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceReplaceSkipped {
    pub namespace: String,
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceReplaceLineResponse {
    /// The flow rewritten (empty when skipped).
    pub updated: Vec<SourceReplaceUpdated>,
    pub skipped: Vec<SourceReplaceSkipped>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceReplaceUpdated {
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/source/replace/line",
    summary = "Replace one match in a flow source",
    tag = "workflow",
    operation_id = "apply_flow_source_replace_line",
    params(WorkspacePath),
    request_body = SourceReplaceLineRequest,
    responses(
        (status = 200, description = "Replaces the ONE match that starts at `line`/`column` (1-based) of the flow's draft source. Always 200: when nothing is written the flow is listed in `skipped` with a reason (unknown flow, in the trash, not yours to manage, no match at that position, or the result is not a valid flow). DRAFT only: nothing is published.", body = SourceReplaceLineResponse),
        (status = 400, description = "`query` is empty or not a valid pattern, or `line` is 0", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn apply_flow_source_replace_line(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<SourceReplaceLineRequest>,
) -> EgretResult<Json<SourceReplaceLineResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    if body.line == 0 {
        return Err(Error::InvalidInput("line must be at least 1".into()));
    }
    let re = body.options.matcher()?;
    let skip = |reason: &str| {
        Json(SourceReplaceLineResponse {
            updated: vec![],
            skipped: vec![SourceReplaceSkipped {
                namespace: body.namespace.clone(),
                id: body.id.clone(),
                reason: reason.to_string(),
            }],
        })
    };
    let Some(uuid) = st
        .repo
        .find_in_workspace(ctx.workspace_id.0, &body.namespace, &body.id)
        .await?
    else {
        return Ok(skip("not found"));
    };
    let rewrite = |src: &str| {
        replace_source_at(
            &re,
            &body.options,
            body.scope,
            src,
            &body.replacement,
            body.line,
            body.column,
        )
    };
    if let Err(inv) = replace_check(&st, &ctx, &rewrite, uuid).await {
        return Ok(skip(&inv.reason));
    }
    match replace_apply(&st, &ctx, &rewrite, uuid).await {
        Ok(()) => {}
        Err(Error::Conflict(_)) => return Ok(skip("the draft changed meanwhile")),
        Err(e) => return Err(e),
    }
    let row = st.repo.get(ctx.workspace_id.0, uuid).await?;
    Ok(Json(SourceReplaceLineResponse {
        updated: vec![SourceReplaceUpdated {
            id: uuid,
            namespace: row.namespace,
            flow_id: row.flow_id,
        }],
        skipped: vec![],
    }))
}

// ---------- Import flow sources (#19 Task 6) ----------
//
// Kestra's `FlowController` `POST /import`: a multipart upload (field
// `fileUpload`) of flow sources -> create-or-update each by identity
// (namespace + id). Differences, all recorded:
// * MULTI-DOCUMENT YAML ONLY (`---` separated). Kestra also takes a zip;
//   egret has no zip reader, so zip import is a follow-up (re-importing the
//   zip `export/*` produces is the owed case).
// * Every flow is written as a DRAFT through the same parse + `repo.create` /
//   `repo.update` path as `POST /flows` / `PUT /flows/{id}`; nothing is
//   published (no `flow_versions` row).
// * `failOnError` defaults to TRUE and then the call is ALL-OR-NOTHING (7f):
//   any bad document is a 400 naming each one and nothing is written. With
//   `failOnError=false` the good documents are imported and the bad ones are
//   listed in `failed` (Kestra's list of failed names, with a reason).

/// `POST /flows/import` query.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct ImportFlowsQuery {
    /// Default `true`: any invalid document refuses the whole upload (400,
    /// nothing written). `false`: import the valid documents and list the
    /// rest in `failed`.
    #[serde(default = "import_fail_on_error_default", rename = "failOnError")]
    #[param(rename = "failOnError")]
    pub fail_on_error: bool,
}

fn import_fail_on_error_default() -> bool {
    true
}

/// `multipart/form-data` body of `POST /flows/import`.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub struct ImportFlowsMultipart {
    /// A YAML file of one or more flows separated by `---` lines.
    #[schema(value_type = String, format = Binary)]
    #[serde(rename = "fileUpload")]
    file_upload: Vec<u8>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ImportedFlowDto {
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
    /// `true` when the flow was new, `false` when an existing draft was updated.
    pub created: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ImportFailedDto {
    /// `namespace.id` when the document parsed, else `document N` (1-based).
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ImportFlowsResponse {
    pub imported: Vec<ImportedFlowDto>,
    pub failed: Vec<ImportFailedDto>,
}

/// Split a multi-document YAML text on `---` separator lines. Blank and
/// comment-only documents are dropped.
fn split_yaml_documents(text: &str) -> Vec<String> {
    let mut docs = vec![String::new()];
    for line in text.lines() {
        if line.trim_end() == "---" {
            docs.push(String::new());
        } else if let Some(cur) = docs.last_mut() {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    docs.into_iter()
        .filter(|d| {
            d.lines()
                .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        })
        .collect()
}

struct ImportDoc {
    namespace: String,
    flow_id: String,
    source: String,
    plan: serde_json::Value,
    /// The existing draft this document updates, with its `updated_at`.
    existing: Option<(Uuid, chrono::DateTime<chrono::Utc>)>,
}

async fn prepare_import_doc(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    source: String,
) -> std::result::Result<ImportDoc, String> {
    let (namespace, flow_id, plan) = parse_draft(&source).map_err(|e| match e {
        Error::InvalidInput(m) => m,
        e => e.to_string(),
    })?;
    require_secret_use(st, ctx, &source)
        .await
        .map_err(|_| USE_SECRETS_REFUSAL.to_string())?;
    let found = st
        .repo
        .find_in_workspace(ctx.workspace_id.0, &namespace, &flow_id)
        .await
        .map_err(|_| "could not be checked".to_string())?;
    let existing = match found {
        None => None,
        Some(id) => {
            let (obj, row) = flow_ref(st, ctx, id, WF_MANAGE)
                .await
                .map_err(|_| "could not be checked".to_string())?;
            if require_object(&*st.pdp, ctx, WF_MANAGE, obj).await.is_err() {
                return Err("not yours to manage".into());
            }
            if row.managed_by.is_some() {
                return Err(crate::repo::FLOW_SYSTEM_MANAGED.into());
            }
            if row.deleted_at.is_some() {
                return Err("an existing flow with this identity is in the trash".into());
            }
            Some((id, row.updated_at))
        }
    };
    Ok(ImportDoc {
        namespace,
        flow_id,
        source,
        plan,
        existing,
    })
}

async fn apply_import_doc(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    doc: ImportDoc,
) -> EgretResult<ImportedFlowDto> {
    let ws = ctx.workspace_id.0;
    let (row, created) = match doc.existing {
        None => (
            st.repo
                .create(
                    ws,
                    ctx.principal.user_id,
                    &CreateFlowInput {
                        namespace: doc.namespace,
                        flow_id: doc.flow_id,
                        source: doc.source,
                        plan: doc.plan,
                        folder_id: None,
                    },
                )
                .await?,
            true,
        ),
        Some((id, updated_at)) => (
            st.repo
                .update(
                    ws,
                    id,
                    ctx.principal.user_id,
                    &UpdateFlowInput {
                        namespace: Some(doc.namespace),
                        flow_id: Some(doc.flow_id),
                        source: Some(doc.source),
                        plan: Some(doc.plan),
                        // Keep the flow where it is.
                        folder_id: None,
                        // Never overwrite a save that landed since the check.
                        if_updated_at: Some(updated_at),
                    },
                )
                .await?,
            false,
        ),
    };
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        if created {
            "workflow_flow:create"
        } else {
            "workflow_flow:update"
        },
        "workflow_flow",
        Some(row.id.to_string()),
        serde_json::json!({
            "namespace": row.namespace,
            "flow_id": row.flow_id,
            "import": true,
        }),
    ));
    Ok(ImportedFlowDto {
        id: row.id,
        namespace: row.namespace,
        flow_id: row.flow_id,
        created,
    })
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/import",
    summary = "Import flows",
    tag = "workflow",
    operation_id = "import_flows",
    params(WorkspacePath, ImportFlowsQuery),
    request_body(content = ImportFlowsMultipart, content_type = "multipart/form-data", description = "A `fileUpload` part holding a multi-document YAML (flows separated by `---`). At most 1000 documents and 8 MiB. Zip archives are not accepted (follow-up)."),
    responses(
        (status = 200, description = "Each valid document was created (new namespace + id) or its draft updated (existing). DRAFTS only: nothing is published. `failed` lists the documents refused when `failOnError=false`.", body = ImportFlowsResponse),
        (status = 400, description = "Nothing was written: the upload is not a readable multipart file, has no documents, has more than 1000, or (with `failOnError=true`, the default) an `invalids` list names every document that does not parse, is a duplicate identity, calls secret() without workflow:use_secrets, is in the trash, is not yours to manage, or is managed by egret (`flow_system_managed`: the flow of a dbt job schedule, or a document with a task only that flow may hold). A divergence from Kestra, which imports the rest.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn import_flows(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ImportFlowsQuery>,
    mut multipart: axum::extract::Multipart,
) -> std::result::Result<Json<ImportFlowsResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let mut text = String::new();
    let mut files = 0usize;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| Error::InvalidInput(format!("unreadable multipart upload: {e}")))?
    {
        let t = field
            .text()
            .await
            .map_err(|e| Error::InvalidInput(format!("unreadable upload part: {e}")))?;
        // Each part is its own YAML stream.
        if files > 0 {
            text.push_str("\n---\n");
        }
        text.push_str(&t);
        files += 1;
    }
    let docs = split_yaml_documents(&text);
    if docs.is_empty() {
        return Err(Error::InvalidInput("the upload holds no flow document".into()).into());
    }
    bulk_gate(&st, &ctx, docs.len()).await?;

    let mut ready = Vec::new();
    let mut failed = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (i, source) in docs.into_iter().enumerate() {
        let fallback = format!("document {}", i + 1);
        match prepare_import_doc(&st, &ctx, source).await {
            Ok(doc) => {
                let name = format!("{}.{}", doc.namespace, doc.flow_id);
                if seen.insert((doc.namespace.clone(), doc.flow_id.clone())) {
                    ready.push(doc);
                } else {
                    failed.push(ImportFailedDto {
                        name,
                        reason: "duplicate: this namespace and id appear twice in the upload"
                            .into(),
                    });
                }
            }
            Err(reason) => failed.push(ImportFailedDto {
                name: fallback,
                reason,
            }),
        }
    }
    if q.fail_on_error && !failed.is_empty() {
        return Err(bulk::BulkError(bulk::BulkErrorResponse {
            message: "nothing was imported: some documents are invalid".into(),
            invalids: failed
                .into_iter()
                .map(|f| bulk::Invalid {
                    id: f.name,
                    reason: f.reason,
                })
                .collect(),
        })
        .into());
    }
    let mut imported = Vec::new();
    for doc in ready {
        let name = format!("{}.{}", doc.namespace, doc.flow_id);
        match apply_import_doc(&st, &ctx, doc).await {
            Ok(dto) => imported.push(dto),
            // A save that landed between the check and the write, or a
            // storage error: reported, the rest still go in.
            Err(e) => failed.push(ImportFailedDto {
                name,
                reason: e.to_string(),
            }),
        }
    }
    Ok(Json(ImportFlowsResponse { imported, failed }))
}

// ---------- Bulk enable / disable / delete (#19 Task 3) ----------
//
// Kestra's `FlowController` `{enable,disable,delete}/by-{ids,query}`. egret's
// 7f convention instead of Kestra's per-item counts: every id is checked first
// and the call is ALL-OR-NOTHING (any bad id refuses it with a 400 naming each
// one, and nothing is applied). Ids are egret flow UUIDs of this workspace.
//
// Enable / disable have no state writer of their own: a flow is switched off by
// `disabled: true` in its source, so both rewrite that key
// (`flow_disabled::set_disabled`) and save the DRAFT -- no publish, as Kestra's
// own enable/disable is a plain flow update. Delete is the single route's
// soft delete (to the trash).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowBulkOp {
    Enable,
    Disable,
    Delete,
}

/// The list filter the by-query bulk routes take. No `trashed`: a flow in the
/// trash is not one of these operations' targets.
#[derive(Debug, Deserialize)]
pub struct FlowBulkQuery {
    pub folder_id: Option<Uuid>,
    pub namespace: Option<String>,
    pub state: Option<String>,
}

/// Read-only: may the caller manage this flow, and can the operation be
/// applied to it.
async fn flow_bulk_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    op: FlowBulkOp,
) -> std::result::Result<(), bulk::Invalid> {
    let (obj, row) = match flow_ref(st, ctx, id, WF_MANAGE).await {
        Ok(r) => r,
        Err(Error::NotFound(_)) => return Err(invalid_id(id, "not found")),
        Err(_) => return Err(invalid_id(id, "could not be checked")),
    };
    if require_object(&*st.pdp, ctx, WF_MANAGE, obj).await.is_err() {
        return Err(invalid_id(id, "not yours to manage"));
    }
    if row.deleted_at.is_some() {
        return Err(invalid_id(id, "in the trash"));
    }
    if row.managed_by.is_some() {
        return Err(invalid_id(id, "managed by egret"));
    }
    match op {
        FlowBulkOp::Delete => Ok(()),
        FlowBulkOp::Enable | FlowBulkOp::Disable => {
            crate::flow_disabled::set_disabled(&row.source, op == FlowBulkOp::Disable)
                .map(|_| ())
                .map_err(|m| invalid_id(id, &m))
        }
    }
}

/// The write and its audit for one flow. The caller has run
/// [`flow_bulk_check`].
async fn flow_bulk_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    op: FlowBulkOp,
) -> EgretResult<()> {
    let ws = ctx.workspace_id.0;
    if op == FlowBulkOp::Delete {
        st.repo.soft_delete(ws, id).await?;
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ws),
            "workflow_flow:delete",
            "workflow_flow",
            Some(id.to_string()),
            serde_json::json!({}),
        ));
        return Ok(());
    }
    let row = st.repo.get(ws, id).await?;
    let source = crate::flow_disabled::set_disabled(&row.source, op == FlowBulkOp::Disable)
        .map_err(Error::InvalidInput)?;
    if source == row.source {
        return Ok(());
    }
    let (namespace, flow_id, plan) = parse_draft(&source)?;
    // Written only if the draft is still the one just read: a save that landed
    // in between is a 409 for this flow, never overwritten.
    let updated = st
        .repo
        .update(
            ws,
            id,
            ctx.principal.user_id,
            &UpdateFlowInput {
                namespace: Some(namespace),
                flow_id: Some(flow_id),
                source: Some(source),
                plan: Some(plan),
                folder_id: None,
                if_updated_at: Some(row.updated_at),
            },
        )
        .await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_flow:update",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({
            "namespace": updated.namespace,
            "flow_id": updated.flow_id,
            "disabled": op == FlowBulkOp::Disable,
        }),
    ));
    Ok(())
}

async fn flow_bulk_by_ids(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    mut ids: Vec<Uuid>,
    op: FlowBulkOp,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(st, ctx, ids.len()).await?;
    // A repeated id would find its row already changed (or gone) the second time.
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    Ok(bulk::bulk_apply(
        ids,
        |id| flow_bulk_check(st, ctx, id, op),
        |id| flow_bulk_apply(st, ctx, id, op),
    )
    .await?)
}

async fn flow_bulk_by_query(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    q: FlowBulkQuery,
    op: FlowBulkOp,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(st, ctx, 0).await?;
    let rows = st
        .repo
        .list(
            ctx.workspace_id.0,
            &ListFilter {
                folder_id: q.folder_id,
                namespace: q.namespace,
                state: q.state,
                trashed: false,
            },
        )
        .await?;
    // Same cap as a by-ids call, and a refusal rather than a silent truncation.
    flow_bulk_by_ids(st, ctx, rows.into_iter().map(|r| r.id).collect(), op).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/enable/by-ids",
    summary = "Enable flows by IDs",
    tag = "workflow",
    operation_id = "enable_flows_by_ids",
    params(WorkspacePath),
    request_body(content = Vec<Uuid>, description = "The ids of the flows to enable (at most 1000)"),
    responses(
        (status = 200, description = "Every listed flow is enabled: its draft source no longer says `disabled: true` (the key is removed). A flow already enabled is left untouched. Saves the DRAFT; nothing is published.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, in another workspace, in the trash or not yours to manage. A divergence from Kestra, which reports a per-flow count.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn enable_flows_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(ids): Json<Vec<Uuid>>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    flow_bulk_by_ids(&st, &ctx, ids, FlowBulkOp::Enable).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/enable/by-query",
    summary = "Enable flows matching a filter",
    tag = "workflow",
    operation_id = "enable_flows_by_query",
    params(
        WorkspacePath,
        ("folder_id" = Option<Uuid>, Query, description = "Only flows in this folder"),
        ("namespace" = Option<String>, Query, description = "Only flows in this namespace"),
        ("state" = Option<String>, Query, description = "Only flows in this state (draft, live, disabled)"),
    ),
    responses(
        (status = 200, description = "Every flow the filter matches (outside the trash) is enabled, as `enable/by-ids`.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn enable_flows_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<FlowBulkQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    flow_bulk_by_query(&st, &ctx, q, FlowBulkOp::Enable).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/disable/by-ids",
    summary = "Disable flows by IDs",
    tag = "workflow",
    operation_id = "disable_flows_by_ids",
    params(WorkspacePath),
    request_body(content = Vec<Uuid>, description = "The ids of the flows to disable (at most 1000)"),
    responses(
        (status = 200, description = "Every listed flow is disabled: its draft source now says `disabled: true`. Saves the DRAFT; nothing is published, so a published version keeps running until the flow is published again.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, in another workspace, in the trash or not yours to manage. A divergence from Kestra, which reports a per-flow count.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn disable_flows_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(ids): Json<Vec<Uuid>>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    flow_bulk_by_ids(&st, &ctx, ids, FlowBulkOp::Disable).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/disable/by-query",
    summary = "Disable flows matching a filter",
    tag = "workflow",
    operation_id = "disable_flows_by_query",
    params(
        WorkspacePath,
        ("folder_id" = Option<Uuid>, Query, description = "Only flows in this folder"),
        ("namespace" = Option<String>, Query, description = "Only flows in this namespace"),
        ("state" = Option<String>, Query, description = "Only flows in this state (draft, live, disabled)"),
    ),
    responses(
        (status = 200, description = "Every flow the filter matches (outside the trash) is disabled, as `disable/by-ids`.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn disable_flows_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<FlowBulkQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    flow_bulk_by_query(&st, &ctx, q, FlowBulkOp::Disable).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/delete/by-ids",
    summary = "Delete flows by IDs",
    tag = "workflow",
    operation_id = "delete_flows_by_ids",
    params(WorkspacePath),
    request_body(content = Vec<Uuid>, description = "The ids of the flows to delete (at most 1000)"),
    responses(
        (status = 200, description = "Every listed flow was moved to the trash, as `DELETE /flows/{id}` does (restorable).", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was deleted: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, in another workspace, already in the trash or not yours to manage. A divergence from Kestra, which reports a per-flow count.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn delete_flows_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(ids): Json<Vec<Uuid>>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    flow_bulk_by_ids(&st, &ctx, ids, FlowBulkOp::Delete).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/delete/by-query",
    summary = "Delete flows matching a filter",
    tag = "workflow",
    operation_id = "delete_flows_by_query",
    params(
        WorkspacePath,
        ("folder_id" = Option<Uuid>, Query, description = "Only flows in this folder"),
        ("namespace" = Option<String>, Query, description = "Only flows in this namespace"),
        ("state" = Option<String>, Query, description = "Only flows in this state (draft, live, disabled)"),
    ),
    responses(
        (status = 200, description = "Every flow the filter matches (outside the trash) was moved to the trash.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was deleted: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn delete_flows_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<FlowBulkQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    flow_bulk_by_query(&st, &ctx, q, FlowBulkOp::Delete).await
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/schema",
    summary = "Get the flow JSON schema",
    tag = "workflow",
    params(WorkspacePath),
    responses(
        (status = 200, description = "The JSON Schema (draft 2020-12) of one flow document as this workspace may publish it: Kestra's definitions filtered to the types and properties egret honours, egret's own types, and the script and plugin types only when this workspace's features allow them. Carries a strong `ETag` and `Cache-Control: private, no-cache`", body = Object),
        (status = 304, description = "`If-None-Match` names the current `ETag`"),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_flow_schema(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    headers: axum::http::HeaderMap,
) -> EgretResult<axum::response::Response> {
    use axum::http::header;
    use axum::response::IntoResponse as _;
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    // The same effective feature set `publish_flow` gates with.
    let disabled = st.workspaces.disabled_features(ctx.workspace_id).await?;
    let features = crate::spec::schema::SchemaFeatures {
        kestra_plugins: !disabled.contains(crate::plugins::FEATURE_KEY),
        containers: !disabled.contains(crate::scripts::FEATURE_KEY),
    };
    let served = crate::spec::schema::served(&features, &st.scripts);
    let cache = [
        (header::ETAG, served.etag.clone()),
        (header::CACHE_CONTROL, "private, no-cache".to_string()),
    ];
    if if_none_match(&headers, &served.etag) {
        return Ok((StatusCode::NOT_MODIFIED, cache).into_response());
    }
    Ok((
        StatusCode::OK,
        cache,
        [(header::CONTENT_TYPE, "application/json".to_string())],
        served.bytes.clone(),
    )
        .into_response())
}

/// Whether `If-None-Match` names `etag` (or is `*`). RFC 9110 §13.1.2 uses
/// the weak comparison here, so a `W/` prefix on a listed tag is ignored.
fn if_none_match(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    headers
        .get_all(axum::http::header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == etag)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/{id}/publish",
    summary = "Publish flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    request_body = PublishFlowRequest,
    responses(
        (status = 200, description = "A new immutable version was frozen and is now live", body = FlowVersionDto),
        (status = 400, description = "The draft does not parse or validate, a task names an unknown type or a type this deployment does not serve (`task_type_not_served`), or a script task is refused by the container gate (workflow_containers off, no or empty allowed-images for its runner, image not allowed)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace, or the flow calls secret() and the caller lacks workflow:use_secrets; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace, or a task references an object that does not exist or belongs to another workspace", body = egret_core::http::ErrorBody),
        (status = 409, description = "The flow is managed by egret (`managed_by` is set, as the flow of a dbt job schedule is): `code: flow_system_managed`, nothing is written", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn publish_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Option<Json<PublishFlowRequest>>,
) -> std::result::Result<Json<FlowVersionDto>, WriteError> {
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    refuse_managed(&st, &ctx, id).await?;
    // I3: the draft `publish_gated` is about to freeze. Read here as well as
    // there: a draft stored before this gate existed (or by a writer that is
    // not these routes) must not be published by someone without the
    // permission. Between this read and `publish_gated`'s, only
    // `create_flow`/`update_flow` can change the draft, and both run the same
    // check, so a source that reaches the freeze without having been checked
    // against SOME holder of the permission cannot exist.
    let draft = st.repo.get(ctx.workspace_id.0, id).await?;
    require_secret_use(&st, &ctx, &draft.source).await?;
    let note = body.map(|Json(b)| b.note).unwrap_or_default();
    // W5a: the workspace half of the script-task gate. `disabled_features` is
    // the effective set, so an absent `workflow_containers` row reads as OFF
    // (its `default_enabled`), exactly as the `WsContext` gate would read it.
    // W5b: the plugin gate's feature is read from the same effective set.
    let disabled = st.workspaces.disabled_features(ctx.workspace_id).await?;
    let feature_enabled = !disabled.contains(crate::scripts::FEATURE_KEY);
    let kestra_plugins_enabled = !disabled.contains(crate::plugins::FEATURE_KEY);
    let version = crate::publish::publish_gated(
        &st.repo,
        &*st.refs,
        ctx.workspace_id.0,
        ctx.principal.user_id,
        id,
        &note,
        &crate::publish::ScriptGate {
            feature_enabled,
            plugin_configurations: &st.scripts.plugin_configurations,
            default_runner: st.scripts.default_runner,
            kestra_plugins_enabled,
        },
    )
    .await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:publish",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({ "version": version.version }),
    ));
    Ok(Json(FlowVersionDto::from(version)))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows/{id}/versions",
    summary = "List flow versions",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "Published versions, newest first", body = Vec<FlowVersionDto>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_flow_versions(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<Json<Vec<FlowVersionDto>>> {
    require_flow(&st, &ctx, id, WF_READ).await?;
    // Containment first, and DELIBERATELY a separate call from the list
    // below: `FlowRepo::list_versions` alone cannot tell "no such flow" from
    // "this flow has zero versions" (both answer an empty `Vec` — its own
    // doc comment says so), and this route's 404 contract must be able to.
    let _ = st.repo.get(ctx.workspace_id.0, id).await?;
    let rows = st.repo.list_versions(ctx.workspace_id.0, id).await?;
    Ok(Json(rows.into_iter().map(FlowVersionDto::from).collect()))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/flows/{id}/revisions",
    summary = "Delete flow revisions",
    tag = "workflow",
    operation_id = "delete_flow_revisions",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
        ("revisions" = Vec<i32>, Query, explode, description = "Revision numbers to delete, repeated (`revisions=1&revisions=2`). A number that names no revision is ignored"),
    ),
    responses(
        (status = 204, description = "The named revisions are deleted"),
        (status = 400, description = "No revision given, or one is not a number", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace", body = egret_core::http::ErrorBody),
        (status = 409, description = "One of the revisions is the flow's live revision; nothing was deleted", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn delete_flow_revisions(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> EgretResult<StatusCode> {
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    refuse_managed(&st, &ctx, id).await?;
    let mut versions = Vec::new();
    for (k, v) in parse_query(raw.as_deref()) {
        if k == "revisions" {
            versions.push(v.parse::<i32>().map_err(|_| {
                Error::InvalidInput(format!("revisions must be whole numbers, got `{v}`"))
            })?);
        }
    }
    if versions.is_empty() {
        return Err(Error::InvalidInput(
            "name at least one revision to delete (`revisions=N`)".into(),
        ));
    }
    let deleted = st
        .repo
        .delete_revisions(ctx.workspace_id.0, id, &versions)
        .await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_flow:delete_revisions",
        "workflow_flow",
        Some(id.to_string()),
        serde_json::json!({ "revisions": versions, "deleted": deleted }),
    ));
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows/{id}/versions/{version}",
    summary = "Get flow version",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
        ("version" = i32, Path, description = "Version number"),
    ),
    responses(
        (status = 200, description = "One published version's frozen snapshot", body = FlowVersionDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow, or no such version of it, in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_flow_version(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, version)): Path<(String, Uuid, i32)>,
) -> EgretResult<Json<FlowVersionDto>> {
    require_flow(&st, &ctx, id, WF_READ).await?;
    let row = st.repo.get_version(ctx.workspace_id.0, id, version).await?;
    Ok(Json(FlowVersionDto::from(row)))
}

// ---------- The flow graph (W7c Task 2, spec §3.4, §3.5, §5) ----------
//
// ```text
// GET  /api/ws/{workspace}/workflows/flows/{id}/graph?version=&subflows=   workflow:read
// POST /api/ws/{workspace}/workflows/flows/graph?subflows=                 workflow:manage
// ```
//
// Both build [`crate::graph::expanded_flow_graph`] with the request's
// workspace as the only place a `Subflow` child is loaded from
// ([`FlowRepo`]'s [`crate::graph::SubflowSource`]). `GET` reads the stored
// draft, or with `version=` that version's frozen `source`; a foreign flow or
// version is the 404 every other read here gives, since both reads are scoped
// by the workspace. `POST` is the editor's: it draws unsaved YAML, so it is
// `:manage` as the validate route is, a parse error is that route's 400 with
// line and column, and YAML that parses but fails validation still gets its
// graph (the refused tasks carry `refusal`).

/// `POST /flows/graph` body: the unsaved YAML to draw.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct FlowGraphRequest {
    pub source: String,
}

/// `GET /flows/{id}/graph`'s typed query parameter. `subflows` is read from
/// the raw query instead ([`subflows_param`]), because it repeats.
#[derive(Debug, Deserialize)]
pub struct FlowGraphQuery {
    pub version: Option<i32>,
}

/// `ErrorBody.code` of a graph over [`crate::graph::MAX_NODES`] (422).
pub const GRAPH_TOO_LARGE_CODE: &str = "graph_too_large";

/// The error of the graph routes: every [`egret_core::Error`], plus the 422
/// `egret_core::Error` has no variant for.
#[derive(Debug)]
pub enum GraphRouteError {
    Core(Error),
    Graph(crate::graph::GraphError),
}

impl From<Error> for GraphRouteError {
    fn from(e: Error) -> Self {
        GraphRouteError::Core(e)
    }
}

impl From<crate::graph::GraphError> for GraphRouteError {
    fn from(e: crate::graph::GraphError) -> Self {
        GraphRouteError::Graph(e)
    }
}

impl axum::response::IntoResponse for GraphRouteError {
    fn into_response(self) -> axum::response::Response {
        use crate::graph::GraphError;
        match self {
            GraphRouteError::Core(e) => e.into_response(),
            GraphRouteError::Graph(e @ GraphError::TooLarge { .. }) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(egret_core::http::ErrorBody {
                    error: e.to_string(),
                    code: Some(GRAPH_TOO_LARGE_CODE.to_string()),
                    details: None,
                }),
            )
                .into_response(),
            GraphRouteError::Graph(e @ (GraphError::Source(_) | GraphError::State(_))) => {
                Error::Internal(anyhow::anyhow!("{e}")).into_response()
            }
        }
    }
}

/// Every `subflows` value of the query string, in order (`?subflows=a&subflows=b`,
/// each percent-decoded). Unknown keys are ignored.
fn subflows_param(raw: Option<&str>) -> std::collections::BTreeSet<String> {
    parse_query(raw)
        .into_iter()
        .filter(|(k, _)| k == "subflows")
        .map(|(_, v)| v)
        .collect()
}

/// Parse unsaved YAML for the editor's routes (validate, graph): a YAML that
/// does not parse is a 400 whose message carries the line and column.
fn parse_unsaved(source: &str) -> EgretResult<crate::models::Flow> {
    parse(source).map_err(|e| {
        Error::InvalidInput(match (e.line, e.column) {
            (Some(l), Some(c)) => format!("{} (line {l}, column {c})", e.message),
            _ => e.message,
        })
    })
}

async fn graph_for(
    st: &WorkflowState,
    ws: Uuid,
    flow: &crate::models::Flow,
    raw_query: Option<&str>,
) -> std::result::Result<Json<crate::graph::FlowGraph>, GraphRouteError> {
    let opts = crate::graph::GraphOptions {
        subflows: subflows_param(raw_query),
        depth: 0,
    };
    Ok(Json(
        crate::graph::expanded_flow_graph(flow, &opts, ws, &st.repo, crate::runtime::served())
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/flows/{id}/graph",
    summary = "Get flow graph",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
        ("version" = Option<i32>, Query, description = "Draw this published version's frozen source instead of the draft"),
        ("subflows" = Option<Vec<String>>, Query, explode, description = "Uids of `Subflow` nodes to expand in place, repeated (`subflows=a&subflows=b`). A uid inside an expansion is `{subflow_uid}/{child_uid}`; a uid that names no `Subflow` node is ignored"),
    ),
    responses(
        (status = 200, description = "The topology of the draft, or of the version", body = crate::graph::FlowGraph),
        (status = 400, description = "`version` is not an integer", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow, or no such version of it, in this workspace", body = egret_core::http::ErrorBody),
        (status = 422, description = "The graph, counted after expansion, has more than 5,000 nodes; the message names the count", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_flow_graph(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<FlowGraphQuery>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> std::result::Result<Json<crate::graph::FlowGraph>, GraphRouteError> {
    require_flow(&st, &ctx, id, WF_READ).await?;
    let ws = ctx.workspace_id.0;
    let source = match q.version {
        // Scoped by the workspace through the flow: a foreign flow's version
        // is `NotFound`, as `get_flow_version` answers.
        Some(v) => {
            let row = st.repo.get_version(ws, id, v).await?;
            row.snapshot
                .get("source")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| {
                    Error::Internal(anyhow::anyhow!(
                        "flow version {} has no source in its snapshot",
                        row.id
                    ))
                })?
        }
        None => st.repo.get(ws, id).await?.source,
    };
    // A stored source parsed when it was saved, so a failure here is ours.
    let flow = parse(&source).map_err(|e| {
        Error::Internal(anyhow::anyhow!(
            "stored source of flow {id} no longer parses: {} (line {:?}, column {:?})",
            e.message,
            e.line,
            e.column
        ))
    })?;
    graph_for(&st, ws, &flow, raw.as_deref()).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/graph",
    summary = "Get the graph of an unsaved flow",
    tag = "workflow",
    params(
        WorkspacePath,
        ("subflows" = Option<Vec<String>>, Query, explode, description = "Uids of `Subflow` nodes to expand in place, repeated (`subflows=a&subflows=b`). A uid inside an expansion is `{subflow_uid}/{child_uid}`; a uid that names no `Subflow` node is ignored"),
    ),
    request_body = FlowGraphRequest,
    responses(
        (status = 200, description = "The topology of the unsaved YAML. A flow that parses but fails validation still gets its graph; its refused tasks carry `refusal`. Nothing is written", body = crate::graph::FlowGraph),
        (status = 400, description = "The YAML does not parse; the message carries the line and column", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 422, description = "The graph, counted after expansion, has more than 5,000 nodes; the message names the count", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn graph_unsaved_flow(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
    Json(body): Json<FlowGraphRequest>,
) -> std::result::Result<Json<crate::graph::FlowGraph>, GraphRouteError> {
    // `:manage`, as the validate routes: the editor draws what is being
    // authored.
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    let flow = parse_unsaved(&body.source)?;
    graph_for(&st, ctx.workspace_id.0, &flow, raw.as_deref()).await
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/{id}/graph",
    summary = "Get execution graph",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        ("subflows" = Option<Vec<String>>, Query, explode, description = "Uids of `Subflow` nodes to expand in place, repeated (`subflows=a&subflows=b`). A `Subflow` whose run started a child execution expands from that execution's frozen source, with its states; otherwise from the child flow's current draft, without states. A uid inside an expansion is `{subflow_uid}/{child_uid}`; a uid that names no `Subflow` node is ignored"),
    ),
    responses(
        (status = 200, description = "The graph of the execution's frozen source, and the state of every node that has a run. A task with no run has no entry; a task in a `Loop` body is folded over every iteration by Kestra's priority, with `iterations` and no `run_id`", body = crate::graph::ExecutionGraph),
        (status = 400, description = "`{id}` is not a UUID", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace; one of another workspace answers exactly this", body = egret_core::http::ErrorBody),
        (status = 422, description = "The graph, counted after expansion, has more than 5,000 nodes; the message names the count", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_execution_graph(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> std::result::Result<Json<crate::graph::ExecutionGraph>, GraphRouteError> {
    use crate::graph::ExecutionSource as _;
    require_exec(&st, &ctx, id, WF_READ).await?;
    let ws = ctx.workspace_id.0;
    // Scoped by the workspace in the read itself: a foreign id is `None`.
    let frozen = st
        .executions
        .frozen(ws, id)
        .await?
        .ok_or_else(|| Error::NotFound("execution".into()))?;
    // The source it ran, frozen at start; it parsed then, so a failure is ours.
    let flow = parse(&frozen.source).map_err(|e| {
        Error::Internal(anyhow::anyhow!(
            "frozen source of execution {id} no longer parses: {} (line {:?}, column {:?})",
            e.message,
            e.line,
            e.column
        ))
    })?;
    let opts = crate::graph::GraphOptions {
        subflows: subflows_param(raw.as_deref()),
        depth: 0,
    };
    Ok(Json(
        crate::graph::execution_graph(
            &flow,
            &frozen.runs,
            &opts,
            ws,
            &st.repo,
            &st.executions,
            crate::runtime::served(),
        )
        .await?,
    ))
}

// ---------- Executions (W10 Task 4) ----------
//
// The READ surface over `workflow.executions` / `workflow.task_runs`, and the
// first time an execution is visible outside the database. Two routes, both
// [`WF_READ`]:
//
// ```text
// GET /api/ws/{workspace}/workflows/executions
// GET /api/ws/{workspace}/workflows/executions/{id}
// ```
//
// **Start, resume and replay landed in W10 Task 5** and are below;
// [`ExecutionRepo`] still has no method that writes, and none of them reaches
// for one — every write goes through `worker::claim`, which holds the
// `FOR NO KEY UPDATE` that repository deliberately does not. **Kill is a finding**;
// see the write section's own comment.
//
// **A foreign execution is a 404 and never a 403.** [`ExecutionRepo::get`]
// answers `NotFound` to a foreign id as well as an unknown one, and
// `egret_core::http` maps that to 404. A 403 would confirm the id is real,
// which is the same disclosure as serving the row — the `chart_id` class
// migration 0128 shipped and spec §8 records.
//
// **No join to `workflow.flows`, and that is a decision rather than an
// omission.** A list row carries `namespace` and `flow_key` — the flow's human
// identity, FROZEN into the execution at start — so nothing here needs the
// `flows` table to name what ran. Joining it would cost three things and buy
// one: `executions_flow_id_fkey` is SINGLE-column with no workspace component
// (unlike the composite parent/trigger FKs), so the join would need its own
// `f.workspace_id = $n` or it would reach across workspaces; an INNER join
// would drop every execution whose `flow_id` is `NULL`, making `rows` disagree
// with the `total` counted by the second, unjoined statement, and a pager
// cannot draw a last page it can never reach; and `flows.flow_id` is TODAY's
// name for a draft that may have been renamed since, so a joined label would
// misreport what an old execution ran. `namespace`/`flow_key` cannot: they are
// what this execution actually ran, and they survive the draft being trashed.

/// One execution as `GET /executions` lists it.
///
/// **No `source`.** It is the whole frozen flow YAML — one document per row —
/// and a fifty-row page would carry fifty of them to show a column that does
/// not exist. The field is not merely omitted here: [`ExecutionRow`] does not
/// have it at all, so no future edit to this DTO can put it back by accident.
/// `GET /executions/{id}` carries it, because a detail page draws the topology
/// from it.
///
/// `workspace_id` is dropped for the reason every other DTO in this module
/// drops it: the `{workspace}` path segment already named it, and a body field
/// that merely echoes the URL is a second place for it to be wrong.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ExecutionListItemDto {
    pub id: Uuid,
    /// The draft this execution came from, and `NULL` once that flow was
    /// deleted permanently from the trash (`FlowRepo::purge`, KI-119) —
    /// **trashing a flow does not clear it**, because `FlowRepo`'s delete is
    /// soft. A trashed flow's executions are still listed, and still findable
    /// by `flow_id`.
    pub flow_id: Option<Uuid>,
    pub namespace: String,
    /// The YAML's own `id`; `flow_id` is taken by the draft's uuid above.
    pub flow_key: String,
    /// Kestra's wire spelling — `RUNNING`, `SUCCESS`, `FAILED`, …
    pub state: String,
    /// The state timeline, as stored: an array of state NAMES, e.g.
    /// `["CREATED","RUNNING","SUCCESS"]`. It carries no timestamps — see
    /// [`TaskRunDto::history`], which is written by the same function.
    #[schema(value_type = Vec<String>)]
    pub history: serde_json::Value,
    #[schema(value_type = Object)]
    pub inputs: serde_json::Value,
    pub seq: i64,
    /// The trigger record, `NULL` for an API start.
    #[schema(value_type = Option<Object>)]
    pub execution_trigger: Option<serde_json::Value>,
    pub trigger_execution_id: Option<Uuid>,
    pub trigger_run_ix: Option<i32>,
    pub parent_execution_id: Option<Uuid>,
    pub parent_run_ix: Option<i32>,
    pub loop_index: Option<i32>,
    pub loop_value: Option<String>,
    pub attempt_number: i32,
    pub origin_offset_ms: i64,
    /// The execution this one is a manual replay of (`POST …/replay`), `NULL`
    /// for every other start. A `CREATE_NEW_EXECUTION` retry is NOT linked
    /// here; it carries `parent_execution_id` instead.
    pub replayed_from_execution_id: Option<Uuid>,
    /// The first time the execution entered `RUNNING`. `NULL` before it runs,
    /// for one that never ran (an SLA that cancelled it at creation), and for
    /// an execution recorded before these times existed — a UI shows that last
    /// case as estimated, never as "not started".
    pub started_at: Option<DateTime<Utc>>,
    /// When the execution entered a terminal state; `NULL` while it has not
    /// (a paused execution has none), and for an execution recorded before
    /// these times existed. Written once: later writes to a finished
    /// execution do not move it.
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The execution's own label column; `null` for none. At start it holds
    /// the labels beyond the flow's own `labels:` (a backfill's, a replay's
    /// copy); once a `Labels` task has run it holds the full merged list, the
    /// flow's labels included. The detail's `effective_labels` is the list to
    /// display. Once a person replaced the labels (`POST …/labels`, package
    /// 7d), it holds the whole visible list, the flow's labels included or
    /// removed.
    pub labels: Option<Vec<LabelDto>>,
    /// The backfill that fired this execution (W7f), `null` otherwise.
    pub backfill_id: Option<Uuid>,
}

/// One execution label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct LabelDto {
    pub key: String,
    pub value: String,
}

impl From<crate::models::Label> for LabelDto {
    fn from(l: crate::models::Label) -> Self {
        Self {
            key: l.key,
            value: l.value,
        }
    }
}

impl From<ExecutionRow> for ExecutionListItemDto {
    fn from(r: ExecutionRow) -> Self {
        let own: Vec<LabelDto> = crate::labels::own_labels(r.labels.as_ref())
            .into_iter()
            .map(LabelDto::from)
            .collect();
        Self {
            id: r.id,
            flow_id: r.flow_id,
            namespace: r.namespace,
            flow_key: r.flow_key,
            state: r.state,
            history: r.history,
            inputs: r.inputs,
            seq: r.seq,
            execution_trigger: r.execution_trigger,
            trigger_execution_id: r.trigger_execution_id,
            trigger_run_ix: r.trigger_run_ix,
            parent_execution_id: r.parent_execution_id,
            parent_run_ix: r.parent_run_ix,
            loop_index: r.loop_index,
            loop_value: r.loop_value,
            attempt_number: r.attempt_number,
            origin_offset_ms: r.origin_offset_ms,
            replayed_from_execution_id: r.replayed_from_execution_id,
            started_at: r.started_at,
            ended_at: r.ended_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
            labels: (!own.is_empty()).then_some(own),
            backfill_id: r.backfill_id,
        }
    }
}

/// One element of [`TaskRunDto::attempts`], as `worker::claim`'s
/// `attempts_json` writes it.
///
/// **The schema of a field that is passed through as stored.** `attempts` is
/// served as the stored `jsonb` (`serde_json::Value`), and this type is what
/// the document says it holds; `tests/executions_routes.rs`
/// (`a_gantt_row_is_computable_from_the_execution_dto_alone`) deserialises a
/// real run's `attempts` into it, so the two cannot drift silently.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AttemptDto {
    /// The attempt's state names, in order, e.g. `["RUNNING","FAILED"]`.
    pub history: Vec<String>,
    /// Milliseconds after the execution's `created_at`.
    pub started_at: i64,
    /// Milliseconds after the execution's `created_at`. Absent while the
    /// attempt is open, and on an attempt recorded before migration 0183.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
}

/// One task run, whole — all twenty-four columns.
///
/// Unlike the execution's own row there is nothing dropped here: a detail page
/// reads ONE execution's runs, so there is no page-sized multiplier the way
/// `executions.source` has one.
///
/// **These are the fields a gantt is drawn from**, and
/// `tests/executions_routes.rs::a_gantt_row_is_computable_from_the_execution_
/// dto_alone` computes one from this DTO and nothing else, so W7 cannot
/// discover a missing field after this package closes. What it uses:
/// [`Self::task_id`] and [`Self::parent_ix`] for the label and the nesting,
/// [`Self::state`] for the bar, [`Self::created_seq`]/[`Self::ended_seq`] for
/// LOGICAL time, and [`Self::started_at`]/[`Self::ended_at`] plus
/// `attempts[].started_at`/`attempts[].ended_at` for WALL-CLOCK time.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TaskRunDto {
    pub id: Uuid,
    pub execution_id: Uuid,
    /// The `RunIx` — the executor's creation order, and the order the detail
    /// route returns these in.
    pub run_ix: i32,
    /// The `TaskIx` — the index into the plan's task list.
    pub task_ix: i32,
    pub task_id: String,
    /// The task's `type:`, and `NULL` exactly when the planned kind is not
    /// runnable — i.e. a flowable the executor drives itself, which is why
    /// such a run has no `attempts` for a gantt to read a start from.
    pub type_id: Option<String>,
    /// The parent run's `run_ix` — a gantt's nesting, `NULL` at the top level.
    pub parent_ix: Option<i32>,
    pub value: Option<String>,
    /// The run's rendered expression (an `If`'s condition, a `Switch`'s
    /// value, a `Loop`'s `values:`, ...), `NULL` until it is rendered. For a
    /// `Loop` whose `values:` named a file it is `"<kestra:/// URI>\n<count>"`
    /// -- the file and how many records it holds -- and **never the records**
    /// (W9a Task 11 fix round 1): they are the file's, read through the
    /// execution file API, and stay out of every task-run response.
    pub rendered: Option<String>,
    pub rendered_run_if: Option<String>,
    pub state: String,
    /// **An array of state NAMES and nothing else** — `["CREATED","RUNNING",
    /// "SUCCESS"]` — written by `worker::claim`'s `states_json`, which maps
    /// each `RunState` to its wire spelling. It is **not** Kestra's
    /// `State.History`, and it carries **no dates**: a timeline drawn from
    /// this alone has an order but no clock. The wall-clock instants are
    /// [`Self::created_at`], [`Self::updated_at`], and `attempts[].started_at`
    /// (milliseconds after the EXECUTION's `created_at`, which is what a
    /// `Tick` is in this engine).
    #[schema(value_type = Vec<String>)]
    pub history: serde_json::Value,
    /// One entry per attempt: `{"history": [...], "started_at": <ms>,
    /// "ended_at": <ms>}`, both in milliseconds after the execution's
    /// `created_at`. `ended_at` is absent while the attempt is open and on an
    /// attempt recorded before it existed; an attempt that a retry followed
    /// ends no later than the next one starts.
    #[schema(value_type = Vec<AttemptDto>)]
    pub attempts: serde_json::Value,
    pub not_before_ms: Option<i64>,
    /// The lease. `NULL` means unclaimed.
    pub claimed_at: Option<DateTime<Utc>>,
    /// The run's outputs, `NULL` for a run that has none: a handler that
    /// returned nothing (a `Log`, a `Sleep`) and any run not yet terminal.
    /// A `SECRET` output inside them -- a `Loop`'s `outputs` list, a
    /// `Subflow`'s copy of its child's flow outputs -- is always `******`.
    #[schema(value_type = Option<Object>)]
    pub outputs: Option<serde_json::Value>,
    pub message: Option<String>,
    /// The executor round this run was created in — LOGICAL time. Two bars
    /// whose wall-clock spans are microseconds apart are still ordered by
    /// this, which is why a gantt wants it beside the timestamps.
    pub created_seq: Option<i64>,
    /// The executor round this run terminated in; `NULL` while it has not.
    pub ended_seq: Option<i64>,
    pub resume_with: Option<String>,
    /// The first time the run entered `RUNNING`: for a worker task, when the
    /// executor handed it to the workers (equal, to the millisecond, to
    /// `attempts[0].started_at`); for a flowable, when the executor first ran
    /// it. Not moved by a resumed pause or a retry. `NULL` for a run that
    /// never ran — `SKIPPED` by `runIf`, or not yet started — and for a run
    /// recorded before these times existed.
    pub started_at: Option<DateTime<Utc>>,
    /// When the run entered a terminal state; `NULL` while it has not, and
    /// cleared if a retry reopens it. Written once per terminal: a later
    /// write to a finished run does not move it.
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<TaskRunRow> for TaskRunDto {
    fn from(r: TaskRunRow) -> Self {
        Self {
            id: r.id,
            execution_id: r.execution_id,
            run_ix: r.run_ix,
            task_ix: r.task_ix,
            task_id: r.task_id,
            type_id: r.type_id,
            parent_ix: r.parent_ix,
            value: r.value,
            rendered: r.rendered,
            rendered_run_if: r.rendered_run_if,
            state: r.state,
            history: r.history,
            attempts: r.attempts,
            not_before_ms: r.not_before_ms,
            claimed_at: r.claimed_at,
            outputs: r.outputs,
            message: r.message,
            created_seq: r.created_seq,
            ended_seq: r.ended_seq,
            resume_with: r.resume_with,
            started_at: r.started_at,
            ended_at: r.ended_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// One execution in full: every list field, plus the two things only a detail
/// page needs — the frozen `source` and every task run, ordered by `run_ix`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ExecutionDto {
    #[serde(flatten)]
    pub execution: ExecutionListItemDto,
    /// The flow source this execution runs, frozen at start. The plan is pure
    /// over it, which is why a detail page can draw the topology from this
    /// string alone.
    pub source: String,
    /// Every task run, in `run_ix` order — the executor's creation order.
    pub runs: Vec<TaskRunDto>,
    /// The flow's `outputs:` as the execution's end evaluated them, typed by
    /// each output's `type`; `null` when none were evaluated: the flow
    /// declares none, the execution has not ended, or the evaluation failed
    /// (the execution then ended `FAILED` and its logs say why). **A
    /// `SECRET` output's value is always `******`** here: the real value is
    /// kept encrypted on the server and no response carries it. A `FILE`
    /// output is a `kestra:///` URI of the execution's own storage, read
    /// through the execution file API. On the detail only: the list leaves
    /// it out, since it can be up to 16 MiB per execution.
    #[schema(value_type = Option<Object>)]
    pub outputs: Option<serde_json::Value>,
    /// Whether the caller may resume and replay this execution: they hold
    /// `workflow:manage` in this workspace. A detail page hides both actions
    /// when this is false; the routes still check for themselves.
    // W7b spec §5.2. The same PDP decision `FlowDto::can_manage` carries, on
    // the execution itself because its flow may be trashed (a 404 to read)
    // while the execution is still readable.
    pub can_manage: bool,
    /// What the run sees as `labels`: the flow's, then `labels`, the later key
    /// winning; or, once a person replaced them (`POST …/labels`), exactly
    /// `labels`. Empty when the frozen source does not parse and nothing was
    /// replaced.
    pub effective_labels: Vec<LabelDto>,
    /// Whether this deployment runs the workflow worker
    /// (`workflow.worker_enabled`, `EGRET_WORKFLOW__WORKER_ENABLED`; off by
    /// default). **False: an execution is created and stays `RUNNING`, and
    /// nothing runs it until an administrator turns the worker on** (KI-013).
    /// The same flag the trigger routes echo ([`TriggerFlags`]).
    pub worker_enabled: bool,
    /// `true` when the execution is `PAUSED` and no task run waits: it was
    /// paused by hand (`POST …/pause`). A resume sends it on; it takes no
    /// inputs. `false` for a `Pause` task or a `LoopUntil` waiting, and for
    /// every other state.
    // Package 7c D1/D11: the rule is `executor::paused_by_hand_of`'s.
    pub paused_by_hand: bool,
    /// `true` when the execution has ended and no task run of it is still
    /// running, `afterExecution:` runs included (`workflow.execution_is_idle`).
    /// Delete and Edit labels need it; the routes check again.
    // Package 7d D10 (plan S7).
    pub idle: bool,
}

impl ExecutionDto {
    fn new(d: ExecutionDetail, can_manage: bool, worker_enabled: bool) -> Self {
        let paused_by_hand = crate::executor::paused_by_hand_of(
            crate::worker::from_wire(&d.execution.state),
            d.runs.iter().map(|r| crate::worker::from_wire(&r.state)),
        );
        let own = crate::labels::own_labels(d.execution.labels.as_ref());
        let flow_labels = crate::spec::parse(&d.source)
            .ok()
            .map(|f| f.labels)
            .unwrap_or_default();
        let effective_labels =
            crate::labels::visible_labels(&flow_labels, &own, d.execution.labels_replaced)
                .into_iter()
                .map(LabelDto::from)
                .collect();
        let terminal = |s: &str| crate::worker::from_wire(s).is_some_and(RunState::is_terminal);
        // `d.runs` already leaves out the rows a restart emptied (`ExecutionRepo::task_runs`),
        // which is what `workflow.execution_is_idle` ignores (migration 0225).
        let idle = terminal(&d.execution.state) && d.runs.iter().all(|r| terminal(&r.state));
        Self {
            effective_labels,
            execution: ExecutionListItemDto::from(d.execution),
            source: d.source,
            runs: d.runs.into_iter().map(TaskRunDto::from).collect(),
            outputs: d.outputs,
            can_manage,
            worker_enabled,
            paused_by_hand,
            idle,
        }
    }
}

/// The PDP's answer to the check every mutating workflow route makes. A PDP
/// that failed is an error, not a "no": only a refusal reads as false.
pub(crate) async fn caller_may_manage(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
) -> EgretResult<bool> {
    refusal_as_false(egret_core::authz::require(&*st.pdp, ctx, WF_MANAGE).await)
}

fn refusal_as_false(r: EgretResult<()>) -> EgretResult<bool> {
    match r {
        Ok(()) => Ok(true),
        Err(Error::Forbidden) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The one place a flow's [`ObjectRef`] is built, so a capability flag and the
/// handler that enforces it ask about the same resource.
fn flow_object_ref(ctx: &egret_core::WorkspaceContext, row: &FlowRow) -> ObjectRef {
    ObjectRef {
        kind: "workflow".into(),
        id: row.id,
        folder_id: row.folder_id,
        workspace_id: ctx.workspace_id,
    }
}

/// Resolve `id` in the caller's workspace to the flow's [`ObjectRef`] and row.
/// An absent / foreign flow is `NotFound` -- but only after the workspace-level
/// `action` check, so a caller holding nothing still gets the 403 the
/// workspace-gated routes always gave.
pub(crate) async fn flow_ref(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    action: &str,
) -> EgretResult<(ObjectRef, FlowRow)> {
    match st.repo.get(ctx.workspace_id.0, id).await {
        Ok(row) => Ok((flow_object_ref(ctx, &row), row)),
        Err(Error::NotFound(w)) => {
            egret_core::authz::require(&*st.pdp, ctx, action).await?;
            Err(Error::NotFound(w))
        }
        Err(e) => Err(e),
    }
}

/// `action` on this one flow: a flow / folder / workspace / object grant all
/// reach it through [`require_object`].
pub(crate) async fn require_flow(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    action: &str,
) -> EgretResult<()> {
    let (obj, _) = flow_ref(st, ctx, id, action).await?;
    require_object(&*st.pdp, ctx, action, obj).await
}

/// Per-object `can_manage` for a flow response (compare `apps::caps`).
/// Refuse a change to a flow egret owns (`409 flow_system_managed`). Called by every route that
/// writes a flow by id, after the permission check, so a caller learns nothing about a flow they
/// may not manage.
async fn refuse_managed(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> EgretResult<()> {
    let row = st.repo.get(ctx.workspace_id.0, id).await?;
    if row.managed_by.is_some() {
        return Err(Error::Conflict(crate::repo::FLOW_SYSTEM_MANAGED.into()));
    }
    Ok(())
}

pub(crate) async fn flow_caller_may_manage(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    row: &FlowRow,
) -> EgretResult<bool> {
    refusal_as_false(require_object(&*st.pdp, ctx, WF_MANAGE, flow_object_ref(ctx, row)).await)
}

/// The flow behind an execution as an [`ObjectRef`]. `None` when the execution
/// names no flow any more (purged): it then has no object to be granted on.
async fn exec_flow_ref(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    action: &str,
) -> EgretResult<Option<ObjectRef>> {
    let flow = match st.executions.flow_of(ctx.workspace_id.0, id).await {
        Ok(f) => f,
        Err(Error::NotFound(w)) => {
            egret_core::authz::require(&*st.pdp, ctx, action).await?;
            return Err(Error::NotFound(w));
        }
        Err(e) => return Err(e),
    };
    let Some(flow) = flow else { return Ok(None) };
    match st.repo.get(ctx.workspace_id.0, flow).await {
        Ok(row) => Ok(Some(flow_object_ref(ctx, &row))),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `action` on the flow an execution belongs to; an execution whose flow is
/// gone falls back to the workspace-level permission.
pub(crate) async fn require_exec(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    action: &str,
) -> EgretResult<()> {
    match exec_flow_ref(st, ctx, id, action).await? {
        Some(obj) => require_object(&*st.pdp, ctx, action, obj).await,
        None => egret_core::authz::require(&*st.pdp, ctx, action).await,
    }
}

/// [`flow_caller_may_manage`] for an execution response.
async fn exec_caller_may_manage(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> EgretResult<bool> {
    match exec_flow_ref(st, ctx, id, WF_MANAGE).await? {
        Some(obj) => refusal_as_false(require_object(&*st.pdp, ctx, WF_MANAGE, obj).await),
        None => caller_may_manage(st, ctx).await,
    }
}

/// One page of executions, with the size of the whole match behind it and the
/// window that was actually served.
///
/// **`limit`/`offset` are echoed because they are CLAMPED**, and a clamp
/// nobody can see is the indefensible one (the same reasoning
/// `egret-dataapi`'s `ActivityCallsQuery::limit` states). A caller that asks
/// for 1000 rows is told it was served 200 rather than having to infer it from
/// a short page — which it could not, since a short page is also what the last
/// page looks like.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ExecutionPageDto {
    pub rows: Vec<ExecutionListItemDto>,
    /// Every execution matching the filter, not just this page's. Counted by a
    /// second statement carrying the same predicates, workspace one included.
    pub total: i64,
    /// The page size actually used, after the clamp.
    pub limit: i64,
    /// The offset actually used, after the clamp.
    pub offset: i64,
    /// Whether this deployment runs the workflow worker
    /// (`workflow.worker_enabled`, `EGRET_WORKFLOW__WORKER_ENABLED`; off by
    /// default). **False: an execution is created and stays `RUNNING`, and
    /// nothing runs it until an administrator turns the worker on** (KI-013).
    /// The same flag the trigger routes echo ([`TriggerFlags`]).
    pub worker_enabled: bool,
}

/// `GET /executions`'s query parameters. Each is optional and each is ANDed
/// with the workspace predicate [`ExecutionRepo::list`] itself carries — never
/// a way to reach another workspace's executions: every filter narrows within
/// `ctx.workspace_id`, and there is no filter that widens past it.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct ListExecutionsQuery {
    /// Only executions started from this draft. A trashed draft still matches:
    /// `FlowRepo`'s delete is soft, so the column keeps pointing at it.
    pub flow_id: Option<Uuid>,
    /// Exactly this namespace. Cannot be combined with `namespace_prefix` (400).
    pub namespace: Option<String>,
    /// This namespace and every namespace beneath it, dot-anchored: `a.b`
    /// matches `a.b` and `a.b.c`, never `a.bc`. A `_` or `%` is a literal
    /// character, not a wildcard. Cannot be combined with `namespace` (400).
    pub namespace_prefix: Option<String>,
    /// The YAML's own `id` — the only filter that still finds an execution
    /// whose `flow_id` was `NULL`ed by a real `DELETE`.
    pub flow_key: Option<String>,
    /// One or more states, **comma-separated** (`RUNNING,FAILED`): a run list
    /// shows failures beside what is in flight.
    ///
    /// **A repeated `state=` key is REFUSED, not narrowed.** axum's `Query`
    /// decodes with `serde_urlencoded`, which answers
    /// ``Err("duplicate field `state`")`` for `?state=A&state=B`; over HTTP
    /// that is a **400**, body ``Failed to deserialize query string: duplicate
    /// field `state` ``. So comma-separation is not a guard against a silent
    /// drop — there is no silent drop — it is simply the spelling this
    /// parameter accepts for more than one value, and a caller who reaches for
    /// the repeated-key spelling is told so rather than served a narrower
    /// answer. `a_repeated_state_key_is_refused_rather_than_silently_narrowed`
    /// in `tests/executions_routes.rs` measures both halves.
    ///
    /// An earlier version of this comment claimed the opposite — that a
    /// repeated key is silently reduced to its last value. The DESIGN it
    /// defended was right and the MECHANISM was false, and the mechanism is
    /// what shipped: it reached `openapi.json` and the generated TypeScript
    /// JSDoc, where a frontend author would have read it and reasoned from it.
    /// **A decision and its mechanism are two claims, and the next person
    /// reasons from the mechanism.**
    ///
    /// **Present but empty (`?state=`) matches nothing**, which is what a UI
    /// that has deselected every chip means. Absent means "every state".
    pub state: Option<String>,
    /// Window over the execution's `created_at`, **inclusive**.
    pub since: Option<DateTime<Utc>>,
    /// Window over the execution's `created_at`, **exclusive**, so consecutive
    /// windows tile without double-counting the row on the boundary.
    pub until: Option<DateTime<Utc>>,
    /// `true`: hide child executions — a loop iteration (`loop_index` set)
    /// and a subflow or flow-trigger child (`trigger_execution_id` set). A
    /// `CREATE_NEW_EXECUTION` retry is NOT hidden: it carries
    /// `parent_execution_id` without a `loop_index`, and continues a root run.
    /// Absent or `false` lists every execution. Cannot be combined with
    /// `parent` (400).
    pub root_only: Option<bool>,
    /// Only the direct children of this execution: the rows whose
    /// `parent_execution_id` or `trigger_execution_id` is this id. An id from
    /// another workspace answers an empty page, never an error. Cannot be
    /// combined with `root_only=true` (400).
    pub parent: Option<Uuid>,
    /// How many rows to return. Default 50, maximum 200; a larger value is
    /// clamped rather than refused, and the clamped value comes back in the
    /// response's own `limit`.
    #[serde(default = "default_execution_limit")]
    pub limit: i64,
    /// How many rows to skip. Negative is clamped to zero.
    #[serde(default)]
    pub offset: i64,
}

fn default_execution_limit() -> i64 {
    DEFAULT_PAGE_LIMIT
}

/// Split the `state` query parameter into the repository's `Option<Vec<String>>`.
///
/// `None` (absent) and `Some(vec![])` (present and empty) are DIFFERENT
/// filters and both are reachable: absent lists every state, empty matches
/// nothing. Blank segments are dropped so `?state=RUNNING,` is one state and
/// not one state plus an unmatchable empty one.
fn parse_state_filter(raw: Option<String>) -> Option<Vec<String>> {
    raw.map(|s| {
        s.split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()
    })
}

/// The filter half of [`ListExecutionsQuery`] (no `limit`/`offset`): what
/// `GET …/executions/export.csv` takes. Field meanings are the list's.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct ExportExecutionsQuery {
    pub flow_id: Option<Uuid>,
    pub namespace: Option<String>,
    pub namespace_prefix: Option<String>,
    pub flow_key: Option<String>,
    /// Comma-separated states, as on the list.
    pub state: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub root_only: Option<bool>,
    pub parent: Option<Uuid>,
}

/// Validate the filter parameters shared by the list and the CSV export, and
/// assemble the repository's [`ExecutionFilter`].
fn execution_filter(q: ExportExecutionsQuery) -> EgretResult<ExecutionFilter> {
    let root_only = q.root_only.unwrap_or(false);
    // Two views of the tree that do not compose: `parent` lists one level
    // beneath an execution, `root_only` hides the children that `parent` is
    // for. A caller who sent both has a bug worth naming. `root_only=false`
    // beside `parent` is the default spelled out and is accepted.
    if root_only && q.parent.is_some() {
        return Err(Error::InvalidInput(
            "`root_only=true` and `parent` cannot be combined: `parent` lists children, which `root_only` hides"
                .into(),
        ));
    }
    // Two answers to one question: the exact namespace, or it and its
    // children. Sending both is a caller bug, named rather than intersected.
    if q.namespace.is_some() && q.namespace_prefix.is_some() {
        return Err(Error::InvalidInput(
            "`namespace` and `namespace_prefix` cannot be combined: send one".into(),
        ));
    }
    Ok(ExecutionFilter {
        flow_id: q.flow_id,
        namespace: q.namespace,
        namespace_prefix: q.namespace_prefix,
        flow_key: q.flow_key,
        states: parse_state_filter(q.state),
        since: q.since,
        until: q.until,
        root_only,
        parent: q.parent,
    })
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions",
    summary = "List executions",
    tag = "workflow",
    params(WorkspacePath, ListExecutionsQuery),
    responses(
        (status = 200, description = "One page of the workspace's executions, newest first, with the total behind it", body = ExecutionPageDto),
        (status = 400, description = "The query string does not decode — a malformed `flow_id`/`parent`/`since`/`until`, a `root_only` that is not `true`/`false`, a non-numeric `limit`/`offset`, or a **repeated** key (`?state=A&state=B` answers `duplicate field state`; several states go in ONE comma-separated `state=`); or `root_only=true` and `parent` were both sent; or `namespace` and `namespace_prefix` were both sent", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_executions(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ListExecutionsQuery>,
) -> EgretResult<Json<ExecutionPageDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    // Clamped HERE as well as in the repository, so the window this response
    // reports is the window that was served. The repository clamps too and
    // must keep doing so -- it is a public type with callers of its own, and a
    // negative `LIMIT` is an ERROR in Postgres rather than an empty page -- but
    // clamping an already-clamped value is a no-op, so the two cannot disagree
    // the way a duplicated predicate could.
    let page = Page {
        limit: q.limit.clamp(1, MAX_PAGE_LIMIT),
        offset: q.offset.max(0),
    };
    let filter = execution_filter(ExportExecutionsQuery {
        flow_id: q.flow_id,
        namespace: q.namespace,
        namespace_prefix: q.namespace_prefix,
        flow_key: q.flow_key,
        state: q.state,
        since: q.since,
        until: q.until,
        root_only: q.root_only,
        parent: q.parent,
    })?;
    let found = st
        .executions
        .list(ctx.workspace_id.0, &filter, page)
        .await?;
    Ok(Json(ExecutionPageDto {
        rows: found
            .rows
            .into_iter()
            .map(ExecutionListItemDto::from)
            .collect(),
        total: found.total,
        limit: page.limit,
        offset: page.offset,
        worker_enabled: st.trigger_flags.worker_enabled,
    }))
}

// ── Execution stats, listing helpers and CSV export (package 7e) ───────────
//
// The author-facing flow id is `flow_key`; `executions.flow_id` is the draft's
// uuid. These routes keep Kestra's wire names (`flowId`, `id`) but every one
// carries a flow_KEY value.

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/namespaces",
    summary = "List execution namespaces",
    tag = "workflow",
    operation_id = "list_execution_namespaces",
    params(WorkspacePath),
    responses(
        (status = 200, description = "The distinct namespaces this workspace has executions in, sorted", body = Vec<String>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_execution_namespaces(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
) -> EgretResult<Json<Vec<String>>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    Ok(Json(
        st.executions
            .distinct_namespaces(ctx.workspace_id.0)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/namespaces/{namespace}/flows",
    summary = "List execution namespace flows",
    tag = "workflow",
    operation_id = "list_execution_namespace_flows",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Exact namespace"),
    ),
    responses(
        (status = 200, description = "The distinct flow ids (flow keys) with executions in this namespace, sorted; empty for an unknown namespace", body = Vec<String>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_execution_namespace_flows(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace)): Path<(String, String)>,
) -> EgretResult<Json<Vec<String>>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    Ok(Json(
        st.executions
            .distinct_flows(ctx.workspace_id.0, &namespace)
            .await?,
    ))
}

/// `GET …/average-duration`'s answer.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AvgDurationDto {
    /// Mean of `ended_at - started_at` over the flow's terminated executions,
    /// in milliseconds; `null` when none has terminated.
    pub avg_duration_ms: Option<i64>,
    /// How many executions the mean is over.
    pub count: i64,
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/namespaces/{namespace}/flows/{flowId}/average-duration",
    summary = "Get a flow's average execution duration",
    tag = "workflow",
    operation_id = "execution_average_duration",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Exact namespace"),
        ("flowId" = String, Path, description = "The flow's id (its flow key, the YAML's `id`)"),
    ),
    responses(
        (status = 200, description = "The average duration of the flow's terminated executions; `avgDurationMs` is null with `count` 0 when there are none (or no such flow)", body = AvgDurationDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn execution_average_duration(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace, flow_key)): Path<(String, String, String)>,
) -> EgretResult<Json<AvgDurationDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let a = st
        .executions
        .average_duration(ctx.workspace_id.0, &namespace, &flow_key)
        .await?;
    Ok(Json(AvgDurationDto {
        avg_duration_ms: a.avg_duration_ms,
        count: a.count,
    }))
}

/// One flow to ask [`latest_executions`] about.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct FlowFilterDto {
    pub namespace: String,
    /// The flow's id (its flow key).
    pub id: String,
}

/// A flow's newest execution, from [`latest_executions`].
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LastExecutionDto {
    pub id: Uuid,
    /// The flow's id (its flow key), as the request named it.
    pub flow_id: String,
    pub namespace: String,
    /// When the execution started (`created_at` if it never ran).
    pub start_date: DateTime<Utc>,
    pub status: String,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/latest",
    summary = "Get the latest executions of flows",
    tag = "workflow",
    operation_id = "latest_executions",
    params(WorkspacePath),
    request_body = Vec<FlowFilterDto>,
    responses(
        (status = 200, description = "The newest execution of each requested flow that has any; flows with none are omitted", body = Vec<LastExecutionDto>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn latest_executions(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(flows): Json<Vec<FlowFilterDto>>,
) -> EgretResult<Json<Vec<LastExecutionDto>>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let pairs: Vec<(String, String)> = flows.into_iter().map(|f| (f.namespace, f.id)).collect();
    let rows = st
        .executions
        .latest_per_flow(ctx.workspace_id.0, &pairs)
        .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| LastExecutionDto {
                id: r.id,
                flow_id: r.flow_id,
                namespace: r.namespace,
                start_date: r.start_date,
                status: r.status,
            })
            .collect(),
    ))
}

/// One CSV field: quoted when it needs it, and defused when a spreadsheet
/// would read it as a formula (`namespace` and `flow_key` are author-typed).
fn csv_field(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    let formula = matches!(v.chars().next(), Some('=' | '+' | '-' | '@' | '\t' | '\r'));
    if formula {
        out.push('\'');
    }
    out.push_str(v);
    if out.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", out.replace('"', "\"\""))
    } else {
        out
    }
}

const EXECUTIONS_CSV_HEADER: &str =
    "id,namespace,flow_id,flow_key,state,created_at,started_at,ended_at,duration_ms,labels\n";

fn execution_csv_line(r: &crate::repo::ExecutionRow) -> String {
    let ts = |t: Option<DateTime<Utc>>| t.map(|t| t.to_rfc3339()).unwrap_or_default();
    let duration_ms = match (r.started_at, r.ended_at) {
        (Some(s), Some(e)) => (e - s).num_milliseconds().to_string(),
        _ => String::new(),
    };
    let labels = r.labels.as_ref().map(|v| v.to_string()).unwrap_or_default();
    format!(
        "{},{},{},{},{},{},{},{},{},{}\n",
        r.id,
        csv_field(&r.namespace),
        r.flow_id.map(|u| u.to_string()).unwrap_or_default(),
        csv_field(&r.flow_key),
        csv_field(&r.state),
        r.created_at.to_rfc3339(),
        ts(r.started_at),
        ts(r.ended_at),
        duration_ms,
        csv_field(&labels),
    )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/export.csv",
    summary = "Export executions as CSV",
    tag = "workflow",
    operation_id = "export_executions_csv",
    params(WorkspacePath, ExportExecutionsQuery),
    responses(
        (status = 200, description = "Every matching execution, newest first, as a streamed CSV (header row first): id, namespace, flow_id (the flow key), state, created_at, started_at, ended_at", content_type = "text/csv", body = String),
        (status = 400, description = "The query string does not decode, or `root_only=true` and `parent` (or `namespace` and `namespace_prefix`) were both sent", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn export_executions_csv(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
) -> EgretResult<axum::response::Response> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let filter = execution_filter(q)?;
    let ws = ctx.workspace_id.0;
    // The repository's cursor borrows the repo, which a response body cannot:
    // a task owns a clone and feeds a small bounded channel, so the export is
    // paced by the client and never held in memory. A dropped client closes
    // the receiver, the next `send` fails, and the task (and its connection)
    // ends.
    let repo = st.executions.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(16);
    tokio::spawn(async move {
        use futures_util::StreamExt as _;
        if tx.send(Ok(EXECUTIONS_CSV_HEADER.into())).await.is_err() {
            return;
        }
        let mut rows = std::pin::pin!(repo.export_cursor(ws, &filter));
        while let Some(row) = rows.next().await {
            let item = match row {
                Ok(r) => Ok(bytes::Bytes::from(execution_csv_line(&r))),
                Err(e) => {
                    tracing::error!(error = %e, "an executions export failed mid-body");
                    Err(std::io::Error::other(e.to_string()))
                }
            };
            let failed = item.is_err();
            if tx.send(item).await.is_err() || failed {
                return;
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut res = axum::response::Response::new(axum::body::Body::from_stream(stream));
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/csv"));
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=executions.csv"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(res)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/{id}",
    summary = "Get execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    responses(
        (status = 200, description = "The execution, its frozen source, and every task run in run_ix order", body = ExecutionDto),
        (status = 400, description = "`{id}` is not a UUID. Decided by axum's `Path` extractor before any handler runs — and AFTER `Auth`, so an anonymous caller still gets 401 and this leaks no existence", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace. **An execution belonging to another workspace answers exactly this**, indistinguishably from one that never existed: a 403 would confirm the id is real.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<Json<ExecutionDto>> {
    require_exec(&st, &ctx, id, WF_READ).await?;
    // No containment pre-check the way `list_flow_versions` needs one: this is
    // a SINGLE call that already answers `NotFound` for a foreign id, so there
    // is no second statement whose empty result could be mistaken for one.
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    let can_manage = exec_caller_may_manage(&st, &ctx, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        can_manage,
        st.trigger_flags.worker_enabled,
    )))
}

// ---------- Follow: poll→SSE (package 7e #2 execution, #3 logs) ----------
//
// Each stream re-reads the store every `st.follow_poll_interval`
// ([`crate::http::follow::FOLLOW_POLL_INTERVAL`], 1 s, in production) and emits
// an SSE event only when something changed -- so one code path serves a live
// run and a historical one, with nothing to keep in sync with the executor.
//
// **Authorisation is `GET …/executions/{id}`'s, and it runs BEFORE the stream
// opens.** `require_exec(…, WF_READ)` resolves existence and ownership, so a
// foreign-workspace or missing id is a 404 *response* -- never an error event
// inside an already-committed 200 stream. Only once that passes is the `Sse`
// response built.

/// Follow one execution as Server-Sent Events (#2).
#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/{id}/follow",
    summary = "Stream an execution's updates",
    tag = "workflow",
    operation_id = "follow_execution",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    responses(
        (status = 200, description = "A `text/event-stream`: the current execution (same shape as `GET …/executions/{id}`) as the first event, then a fresh event each time it changes. On a terminal state one final event is sent and the stream closes. The poll interval is 1 s.", content_type = "text/event-stream", body = ExecutionDto),
        (status = 400, description = "`{id}` is not a UUID", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed. **Answered before the stream opens**, so a foreign id is a 404 response and never a 200 stream.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn follow_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<impl axum::response::IntoResponse> {
    // 404/403 BEFORE the stream opens -- the same check `get_execution` makes.
    require_exec(&st, &ctx, id, WF_READ).await?;
    let ws = ctx.workspace_id.0;
    // `can_manage` is a per-object PDP decision; it does not change for the life
    // of a follow, so it is decided once here (where a refusal can still become
    // an error response) rather than on every poll.
    let can_manage = exec_caller_may_manage(&st, &ctx, id).await?;
    let worker_enabled = st.trigger_flags.worker_enabled;

    struct FollowExec {
        st: WorkflowState,
        ws: Uuid,
        id: Uuid,
        interval: std::time::Duration,
        can_manage: bool,
        worker_enabled: bool,
        last: Option<String>,
        first: bool,
        done: bool,
    }
    let seed = FollowExec {
        interval: st.follow_poll_interval,
        st,
        ws,
        id,
        can_manage,
        worker_enabled,
        last: None,
        first: true,
        done: false,
    };
    let stream = futures_util::stream::unfold(seed, |mut s| async move {
        loop {
            if s.done {
                return None;
            }
            if s.first {
                s.first = false;
            } else {
                tokio::time::sleep(s.interval).await;
            }
            // The row is gone (deleted mid-follow): end the stream cleanly.
            let Ok(detail) = s.st.executions.get(s.ws, s.id).await else {
                return None;
            };
            let state = detail.execution.state.clone();
            let terminal = crate::worker::from_wire(&state).is_some_and(RunState::is_terminal);
            let dto = ExecutionDto::new(detail, s.can_manage, s.worker_enabled);
            let json = serde_json::to_string(&dto).unwrap_or_default();
            let changed = s.last.as_deref() != Some(json.as_str());
            if terminal {
                // One final event, then end -- emit it even if somehow
                // unchanged, so a stream that opens on an already-terminal
                // execution still sends exactly one snapshot.
                s.done = true;
                s.last = Some(json.clone());
                return Some((Ok(Event::default().data(json)), s));
            }
            if changed {
                s.last = Some(json.clone());
                return Some((Ok(Event::default().data(json)), s));
            }
            // Nothing changed and not terminal: wait and poll again, emitting
            // no event (the keep-alive holds the connection open).
        }
    });
    Ok(crate::http::follow::sse_from_poll(stream))
}

// ---------- Eval (package 7e #1a, #1b) ----------
//
// POST /api/ws/{workspace}/workflows/executions/{id}/eval
// POST /api/ws/{workspace}/workflows/executions/{id}/task-runs/{task_run_id}/eval
//
// Render one Pebble expression against the STORED execution (or task-run)
// context — [`crate::eval`] builds it from the stored rows, mirroring the
// worker's live `Surface::context`. A broken expression is a 200 whose body
// carries `error`, never a request error; a SECRET expression is sealed by
// construction and arrives in that same `error` field. `workflow:read` gates
// both: eval only reads, so there is no `workflow:manage`/`egret.sql` gate.

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/eval",
    summary = "Evaluate an expression against an execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    request_body(
        content = String,
        description = "The Pebble expression to render, as the raw request body",
        content_type = "text/plain",
    ),
    responses(
        (status = 200, description = "The render result in the execution context: `{result}` on success, or `{error}` when the expression does not render — a broken expression is a 200, not a 400. A SECRET expression (`{{ secret('X') }}`) is sealed and arrives as `error`, and `{{ inputs.<secret> }}` renders the mask.", body = crate::eval::EvalResultDto),
        (status = 400, description = "`{id}` is not a UUID", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Evaluate one Pebble expression against an execution's stored context (#1a).
async fn eval_execution_expression(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    expr: String,
) -> EgretResult<Json<crate::eval::EvalResultDto>> {
    require_exec(&st, &ctx, id, WF_READ).await?;
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(Json(crate::eval::eval_expression(&detail, None, &expr)))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/task-runs/{task_run_id}/eval",
    summary = "Evaluate an expression against a task run",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        ("task_run_id" = Uuid, Path, description = "Task run id"),
    ),
    request_body(
        content = String,
        description = "The Pebble expression to render, as the raw request body",
        content_type = "text/plain",
    ),
    responses(
        (status = 200, description = "The render result in the task-run context: the execution context plus `task` and `taskrun`. `{result}` on success, `{error}` on a render error (200, not 400); a SECRET expression is sealed and arrives as `error`.", body = crate::eval::EvalResultDto),
        (status = 400, description = "`{id}` or `{task_run_id}` is not a UUID", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, or no task run of it with this id", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Evaluate one Pebble expression against a task-run's stored context (#1b).
async fn eval_task_run_expression(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, task_run_id)): Path<(String, Uuid, Uuid)>,
    expr: String,
) -> EgretResult<Json<crate::eval::EvalResultDto>> {
    require_exec(&st, &ctx, id, WF_READ).await?;
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    // A task run that is not this execution's is a 404, as the detail route
    // answers a foreign execution id. `stored_context` is the single place that
    // decides "unknown run"; the subsequent render rebuilds the same context.
    crate::eval::stored_context(&detail, Some(task_run_id))
        .map_err(|_| Error::NotFound("task run".into()))?;
    Ok(Json(crate::eval::eval_expression(
        &detail,
        Some(task_run_id),
        &expr,
    )))
}

// ---------- Metrics read (package #15b) ----------
//
// GET /api/ws/{workspace}/workflows/metrics/executions/{execution}
// GET /api/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}
// GET /api/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}/{task_id}
// GET /api/ws/{workspace}/workflows/metrics/tasks/{namespace}/{flow}
//
// Over `workflow.metrics`. Every query is scoped by the caller's workspace (defense
// in depth) and each route is gated at OBJECT level (`require_exec` /
// `require_flow`), so another workspace's execution or flow reads as an empty answer.

/// One metric a task recorded.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetricRowDto {
    pub id: Uuid,
    pub execution_id: Uuid,
    pub task_run_id: Uuid,
    pub task_id: String,
    pub namespace: String,
    pub flow_key: String,
    /// `counter` | `gauge` | `timer` (a timer's value is in seconds).
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub value: f64,
    #[schema(value_type = Object)]
    pub tags: serde_json::Value,
    pub timestamp: DateTime<Utc>,
}

impl From<crate::metrics::MetricRow> for MetricRowDto {
    fn from(r: crate::metrics::MetricRow) -> Self {
        Self {
            id: r.id,
            execution_id: r.execution_id,
            task_run_id: r.task_run_id,
            task_id: r.task_id,
            namespace: r.namespace,
            flow_key: r.flow_key,
            kind: r.kind,
            name: r.name,
            value: r.value,
            tags: r.tags,
            timestamp: r.timestamp,
        }
    }
}

/// One page of metrics, with the size of the whole match and the window that
/// was actually served (`limit` is clamped to 1..=200).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MetricPageDto {
    pub rows: Vec<MetricRowDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

/// `GET …/metrics/executions/{execution}`'s query.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct MetricsQuery {
    /// Only metrics of this task (the YAML's task `id`).
    pub task_id: Option<String>,
    /// Only metrics of this task run.
    pub task_run_id: Option<Uuid>,
    /// Page size, clamped to 1..=200 (default 50).
    #[serde(default = "default_page_limit")]
    #[param(minimum = 1, maximum = 200, default = 50)]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_page_limit() -> i64 {
    DEFAULT_PAGE_LIMIT
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/metrics/executions/{execution}",
    summary = "List execution metrics",
    operation_id = "list_execution_metrics",
    tag = "workflow",
    params(
        WorkspacePath,
        ("execution" = Uuid, Path, description = "Execution id"),
        MetricsQuery,
    ),
    responses(
        (status = 200, description = "A page of the execution's metrics, newest first", body = MetricPageDto),
        (status = 400, description = "A malformed `execution`, `taskRunId`, `limit` or `offset`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission on the execution's flow, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_execution_metrics(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, execution)): Path<(String, Uuid)>,
    Query(q): Query<MetricsQuery>,
) -> EgretResult<Json<MetricPageDto>> {
    // Object-level on the execution's flow, as the logs / outputs routes.
    require_exec(&st, &ctx, execution, WF_READ).await?;
    let page = Page {
        limit: q.limit.clamp(1, MAX_PAGE_LIMIT),
        offset: q.offset.max(0),
    };
    let found = crate::metrics::find_by_execution(
        &st.db.pool,
        ctx.workspace_id.0,
        execution,
        q.task_id.as_deref(),
        q.task_run_id,
        page,
    )
    .await?;
    Ok(Json(MetricPageDto {
        rows: found.rows.into_iter().map(MetricRowDto::from).collect(),
        total: found.total,
        limit: page.limit,
        offset: page.offset,
    }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}",
    summary = "List flow metric names",
    operation_id = "list_flow_metric_names",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Flow namespace"),
        ("flow" = String, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "The distinct metric names the flow recorded, sorted", body = Vec<String>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_flow_metric_names(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace, flow)): Path<(String, String, String)>,
) -> EgretResult<Json<Vec<String>>> {
    require_flow_by_name(&st, &ctx, &namespace, &flow).await?;
    Ok(Json(
        crate::metrics::flow_metric_names(&st.db.pool, ctx.workspace_id.0, &namespace, &flow)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}/{task_id}",
    summary = "List task metric names",
    operation_id = "list_task_metric_names",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Flow namespace"),
        ("flow" = String, Path, description = "Flow id"),
        ("task_id" = String, Path, description = "Task id"),
    ),
    responses(
        (status = 200, description = "The distinct metric names the task recorded, sorted", body = Vec<String>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_task_metric_names(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace, flow, task_id)): Path<(String, String, String, String)>,
) -> EgretResult<Json<Vec<String>>> {
    require_flow_by_name(&st, &ctx, &namespace, &flow).await?;
    Ok(Json(
        crate::metrics::task_metric_names(
            &st.db.pool,
            ctx.workspace_id.0,
            &namespace,
            &flow,
            &task_id,
        )
        .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/metrics/tasks/{namespace}/{flow}",
    summary = "List tasks with metrics",
    operation_id = "list_tasks_with_metrics",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Flow namespace"),
        ("flow" = String, Path, description = "Flow id"),
    ),
    responses(
        (status = 200, description = "The distinct task ids of the flow that recorded a metric, sorted", body = Vec<String>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_tasks_with_metrics(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace, flow)): Path<(String, String, String)>,
) -> EgretResult<Json<Vec<String>>> {
    require_flow_by_name(&st, &ctx, &namespace, &flow).await?;
    Ok(Json(
        crate::metrics::tasks_with_metrics(&st.db.pool, ctx.workspace_id.0, &namespace, &flow)
            .await?,
    ))
}

/// Object-level `workflow:read` on the flow a metrics route names by
/// `(namespace, flow)`: resolved in the caller's workspace, then guarded as
/// the sibling flow reads are ([`require_flow`]). A name no flow holds (never
/// created, or purged while its metrics remain) has no object to be granted
/// on, so it falls back to the workspace-level permission -- the same choice
/// [`require_exec`] makes for an execution whose flow is gone -- and answers
/// the empty result the workspace-scoped query gives.
async fn require_flow_by_name(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    namespace: &str,
    flow: &str,
) -> EgretResult<()> {
    match st
        .repo
        .find_in_workspace(ctx.workspace_id.0, namespace, flow)
        .await?
    {
        Some(id) => require_flow(st, ctx, id, WF_READ).await,
        None => egret_core::authz::require(&*st.pdp, ctx, WF_READ).await,
    }
}

/// One bucket of an aggregated metric series.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MetricAggregationDto {
    /// The metric name; null for a bucket without data.
    pub name: Option<String>,
    pub value: f64,
    pub date: DateTime<Utc>,
}

/// A dense date-bucketed series (buckets without data carry `0.0`).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MetricAggregationsDto {
    /// The bucket unit: `month` | `week` | `day` | `hour` | `minute`, derived
    /// from the span of the window.
    pub group_by: String,
    pub aggregations: Vec<MetricAggregationDto>,
}

/// `GET …/metrics/aggregates/…`'s query.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct MetricAggregateQuery {
    /// RFC 3339 start of the window (inclusive); default now - 30 days.
    pub start_date: Option<String>,
    /// RFC 3339 end of the window (inclusive); default now.
    pub end_date: Option<String>,
    /// `sum` (default) | `avg` | `min` | `max`.
    pub aggregation: Option<String>,
}

fn parse_metric_date(name: &str, v: &str) -> EgretResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| Error::InvalidInput(format!("{name} must be an RFC 3339 timestamp")))
}

async fn run_metric_aggregate(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    namespace: &str,
    flow: &str,
    task_id: Option<&str>,
    metric: &str,
    q: MetricAggregateQuery,
) -> EgretResult<Json<MetricAggregationsDto>> {
    require_flow_by_name(st, ctx, namespace, flow).await?;
    let agg = match q.aggregation.as_deref() {
        Some(a) => crate::metrics::Aggregation::parse(a)?,
        None => crate::metrics::Aggregation::default(),
    };
    let now = Utc::now();
    let end = match q.end_date.as_deref() {
        Some(v) => parse_metric_date("endDate", v)?,
        None => now,
    };
    let start = match q.start_date.as_deref() {
        Some(v) => parse_metric_date("startDate", v)?,
        None => now - chrono::Duration::days(30),
    };
    let out = crate::metrics::aggregate(
        &st.db.pool,
        ctx.workspace_id.0,
        namespace,
        flow,
        task_id,
        metric,
        start,
        end,
        agg,
    )
    .await?;
    Ok(Json(MetricAggregationsDto {
        group_by: out.group_by,
        aggregations: out
            .aggregations
            .into_iter()
            .map(|a| MetricAggregationDto {
                name: a.name,
                value: a.value,
                date: a.date,
            })
            .collect(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{metric}",
    summary = "Aggregate flow metric",
    operation_id = "aggregate_flow_metric",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Flow namespace"),
        ("flow" = String, Path, description = "Flow id"),
        ("metric" = String, Path, description = "Metric name"),
        MetricAggregateQuery,
    ),
    responses(
        (status = 200, description = "A dense date-bucketed series", body = MetricAggregationsDto),
        (status = 400, description = "An unknown `aggregation`, an unparseable date, or startDate after endDate", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn aggregate_flow_metric(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace, flow, metric)): Path<(String, String, String, String)>,
    Query(q): Query<MetricAggregateQuery>,
) -> EgretResult<Json<MetricAggregationsDto>> {
    run_metric_aggregate(&st, &ctx, &namespace, &flow, None, &metric, q).await
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{task_id}/{metric}",
    summary = "Aggregate task metric",
    operation_id = "aggregate_task_metric",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "Flow namespace"),
        ("flow" = String, Path, description = "Flow id"),
        ("task_id" = String, Path, description = "Task id"),
        ("metric" = String, Path, description = "Metric name"),
        MetricAggregateQuery,
    ),
    responses(
        (status = 200, description = "A dense date-bucketed series for one task", body = MetricAggregationsDto),
        (status = 400, description = "An unknown `aggregation`, an unparseable date, or startDate after endDate", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn aggregate_task_metric(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace, flow, task_id, metric)): Path<(String, String, String, String, String)>,
    Query(q): Query<MetricAggregateQuery>,
) -> EgretResult<Json<MetricAggregationsDto>> {
    run_metric_aggregate(&st, &ctx, &namespace, &flow, Some(&task_id), &metric, q).await
}

// ---------- Execution logs (W11 Task 5, spec §6) ----------
//
// GET /api/ws/{workspace}/workflows/executions/{id}/logs
//
// A cursor over `workflow.task_logs`, not W10's offset: the log is append-only
// and grows while it is read, and offset paging over a growing set repeats or
// skips rows. W7's logs panel polls it.

/// `GET …/logs`' default `limit` (spec §6).
pub const DEFAULT_LOG_PAGE_LIMIT: i64 = 500;
/// `GET …/logs`' largest `limit` (spec §6). A larger one is **refused (400)**,
/// not clamped: a cursor client that asked for more than it got could not tell
/// a clamp from the end of what has settled.
pub const MAX_LOG_PAGE_LIMIT: i64 = 2_000;

fn default_log_limit() -> i64 {
    DEFAULT_LOG_PAGE_LIMIT
}

/// `GET …/executions/{id}/logs`' query parameters. Every filter narrows within
/// the one execution; none widens past it.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct ExecutionLogsQuery {
    /// The cursor: only lines with an `id` greater than this. Omit it for the
    /// first call, then pass the previous response's `next_after`.
    pub after: Option<i64>,
    /// How many lines to return, 1..=2000 (default 500). Outside that range is
    /// a 400, not a clamp.
    #[serde(default = "default_log_limit")]
    #[param(minimum = 1, maximum = 2000, default = 500)]
    pub limit: i64,
    /// Only lines of this task (the YAML's task `id`).
    pub task_id: Option<String>,
    /// Only lines of this task run.
    pub task_run_id: Option<Uuid>,
    /// Only lines at this level or above. The five names, upper case, compared
    /// case-sensitively; anything else is a 400.
    pub min_level: Option<LogLevel>,
}

/// One stored log line. `task_id`, `task_run_id` and `attempt` are all `null`
/// for a line about the execution rather than one run; `attempt` is 0-based,
/// as Kestra's is. A line longer than 15,360 characters was stored as several
/// consecutive lines (W11 D6), so there is no `truncated` flag.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct LogLineDto {
    /// The cursor value: strictly increasing in the order lines are served.
    pub id: i64,
    pub task_id: Option<String>,
    pub task_run_id: Option<Uuid>,
    pub attempt: Option<i32>,
    pub level: LogLevel,
    /// When the line was produced, by the worker's clock.
    pub ts: DateTime<Utc>,
    pub message: String,
}

impl From<StoredLine> for LogLineDto {
    fn from(l: StoredLine) -> Self {
        Self {
            id: l.id,
            task_id: l.task_id,
            task_run_id: l.task_run_id,
            attempt: l.attempt,
            level: l.level,
            ts: l.ts,
            message: l.message,
        }
    }
}

/// One page of an execution's log.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct LogPageDto {
    /// In `id` order, at most `limit` of them.
    pub items: Vec<LogLineDto>,
    /// The last returned `id` -- the next call's `after` -- or `null` when
    /// nothing was returned (keep the `after` you sent).
    pub next_after: Option<i64>,
    /// The execution's state (Kestra's wire spelling, `RUNNING`, `SUCCESS`,
    /// ...), read on this call. For display: **do not stop polling on a
    /// terminal state alone** -- see `complete`.
    pub execution_state: String,
    /// The execution is idle -- terminal AND every one of its task runs
    /// terminal, `afterExecution:` runs included -- AND the later of its last
    /// update and its last run's end is more than the 2 s settle lag ago.
    /// **Stop polling when `complete` is true and `items` is empty**: then
    /// every stored line has been served. A terminal `execution_state` alone
    /// is not enough -- an `afterExecution:` run may still be logging, and the
    /// last lines may be younger than the settle lag and not served yet.
    pub complete: bool,
}

/// An execution's log lines after a cursor, in `id` order.
///
/// **Lines appear about 2 seconds after they are written (the settle lag,
/// [`crate::logs::SETTLE_LAG`]).** A page stops before the first line whose
/// `inserted_at` is less than 2 s old, and serves nothing above it. The reason
/// is out-of-order commits: `bigserial` ids are allocated at insert and
/// committed later, so with two writers (two egret replicas) id 100 can
/// commit after id 101. A client that had read 101 and moved its cursor past
/// it would never see 100. Holding lines back until the lowest unserved one
/// has settled lets the lower id commit first, provided a log write lasts less
/// than half the lag (a log batch is one short `INSERT`).
///
/// **When to stop polling: on `complete && items.is_empty()`, never on a
/// terminal `execution_state` alone.** A run's lines are inserted before its
/// outcome commits (`RunLog::finish` waits on the log writer's flush barrier),
/// so once the execution has been idle (terminal AND every task run terminal,
/// `afterExecution:` runs included; `workflow.execution_is_idle`) for longer
/// than the settle lag (counted from the later of the execution's last update
/// and its last run's end), every line it will ever have is visible;
/// `complete` says exactly that. A terminal state seen earlier can still have
/// its last lines inside the lag. `complete` does NOT mean every
/// line the run printed was stored: see spec §11 for the cases (the process
/// dying, a dropped batch, a log-write fault during which the barrier does not
/// wait, a run executed twice).
///
/// Authorisation is exactly `GET …/executions/{id}`'s: `WsContext` (session,
/// membership, the `workflows` feature gate), then `workflow:read`, then
/// [`ExecutionRepo::log_status`] for existence and ownership (the same
/// contract as `ExecutionRepo::get`, one row, no source or task runs) -- **an
/// execution in another workspace is a 404, never a 403** -- and only then the
/// page, which filters on the workspace AND the execution again.
#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/{id}/logs",
    summary = "Get execution logs", description = "Returns the logs of a workflow execution, optionally filtered by node.",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        ExecutionLogsQuery,
    ),
    responses(
        (status = 200, description = "Up to `limit` settled lines after `after`, in id order, with the next cursor, the execution's current state, and `complete`. Lines appear about 2 s after they are written (the settle lag guards against out-of-order commits). Stop polling on `complete` with no `items`, not on a terminal state alone: an ended execution's `afterExecution:` runs can still be logging.", body = LogPageDto),
        (status = 400, description = "`limit` outside 1..=2000, a `min_level` that is not one of TRACE/DEBUG/INFO/WARN/ERROR, or a malformed `{id}`/`after`/`task_run_id`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace. **An execution belonging to another workspace answers exactly this**, indistinguishably from one that never existed.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_execution_logs(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<ExecutionLogsQuery>,
) -> EgretResult<Json<LogPageDto>> {
    require_exec(&st, &ctx, id, WF_READ).await?;
    if !(1..=MAX_LOG_PAGE_LIMIT).contains(&q.limit) {
        return Err(Error::InvalidInput(format!(
            "limit must be between 1 and {MAX_LOG_PAGE_LIMIT}, got {}",
            q.limit
        )));
    }
    // Existence AND ownership: `NotFound` for a foreign id, before any line is
    // read. `LogRepo::page` also filters on the workspace, but an empty page
    // would be a 200 -- the existence check is what makes a foreign id a 404.
    let status = st.executions.log_status(ctx.workspace_id.0, id).await?;
    let lines = st
        .logs
        .page(
            ctx.workspace_id.0,
            id,
            &LogQuery {
                after: q.after,
                limit: q.limit,
                task_id: q.task_id,
                task_run_id: q.task_run_id,
                min_level: q.min_level,
            },
        )
        .await?;
    let next_after = lines.last().map(|l| l.id);
    Ok(Json(LogPageDto {
        items: lines.into_iter().map(LogLineDto::from).collect(),
        next_after,
        execution_state: status.state,
        complete: status.complete,
    }))
}

/// Follow an execution's log as Server-Sent Events (#3).
///
/// A watermark poll loop: each tick pages the lines after the last served `id`
/// (reusing `get_execution_logs`' settle-watermark `LogRepo::page`) and, when
/// there are any, emits one [`LogPageDto`] -- the SAME shape the paged route
/// returns -- advancing the watermark. The stream ends on the 7d settle rule:
/// `complete` (terminal AND the tail drained past the settle lag) with no new
/// lines, never on a terminal state alone. Authorisation and the 404-before-the-
/// stream guarantee are `get_execution_logs`'; see the follow section's note.
#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/{id}/logs/follow",
    summary = "Stream an execution's logs", description = "Streams new log lines of a running workflow execution as server-sent events.",
    tag = "workflow",
    operation_id = "follow_execution_logs",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    responses(
        (status = 200, description = "A `text/event-stream`: each event is a page of new log lines (same shape as `GET …/executions/{id}/logs`) after the stream's watermark, in id order, carrying the execution state and `complete`. The stream closes once `complete` is true and no new lines remain -- terminal AND the tail drained past the 2 s settle lag, not a terminal state alone. The poll interval is 1 s.", content_type = "text/event-stream", body = LogPageDto),
        (status = 400, description = "`{id}` is not a UUID", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed. **Answered before the stream opens.**", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn follow_execution_logs(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> EgretResult<impl axum::response::IntoResponse> {
    // 404/403 BEFORE the stream opens -- the same check `get_execution_logs` makes.
    require_exec(&st, &ctx, id, WF_READ).await?;
    let ws = ctx.workspace_id.0;

    struct FollowLogs {
        st: WorkflowState,
        ws: Uuid,
        id: Uuid,
        interval: std::time::Duration,
        after: Option<i64>,
        first: bool,
    }
    let seed = FollowLogs {
        interval: st.follow_poll_interval,
        st,
        ws,
        id,
        after: None,
        first: true,
    };
    let stream = futures_util::stream::unfold(seed, |mut s| async move {
        loop {
            if s.first {
                s.first = false;
            } else {
                tokio::time::sleep(s.interval).await;
            }
            let Ok(lines) =
                s.st.logs
                    .page(
                        s.ws,
                        s.id,
                        &LogQuery {
                            after: s.after,
                            limit: MAX_LOG_PAGE_LIMIT,
                            task_id: None,
                            task_run_id: None,
                            min_level: None,
                        },
                    )
                    .await
            else {
                return None;
            };
            // Read the state on the same tick, so `complete` is never staler
            // than the page it accompanies.
            let Ok(status) = s.st.executions.log_status(s.ws, s.id).await else {
                return None;
            };
            if !lines.is_empty() {
                let next_after = lines.last().map(|l| l.id);
                s.after = next_after;
                let page = LogPageDto {
                    items: lines.into_iter().map(LogLineDto::from).collect(),
                    next_after,
                    execution_state: status.state,
                    complete: status.complete,
                };
                let json = serde_json::to_string(&page).unwrap_or_default();
                return Some((Ok(Event::default().data(json)), s));
            }
            // No new lines. End only when the execution is complete -- terminal
            // AND every settled line already served (7d's settle-watermark
            // rule, the same stop condition the paged route documents). A
            // terminal state alone is not enough: a late `afterExecution:` line
            // may still be inside the settle lag.
            if status.complete {
                return None;
            }
            // Otherwise wait and poll again.
        }
    });
    Ok(crate::http::follow::sse_from_poll(stream))
}

// ---------- Delete, labels, log download, log delete (package 7d) ----------
//
// DELETE /api/ws/{workspace}/workflows/executions/{id}
// POST   /api/ws/{workspace}/workflows/executions/{id}/labels
// GET    /api/ws/{workspace}/workflows/executions/{id}/logs/download
// DELETE /api/ws/{workspace}/workflows/executions/{id}/logs
//
// None of the four looks at the flow (plan S13): a trashed or purged flow
// blocks nothing, as `GET …/logs` does not look at it either.

/// `DELETE …/executions/{id}`'s query (package 7d D1, Q5; Kestra's
/// `deleteLogs`, `deleteMetrics`, `deleteStorage`).
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
// The handler takes `Result<Query<…>, _>`, which utoipa cannot read the
// parameter location from.
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct DeleteExecutionQuery {
    /// Default true: also delete the stored files of the execution, its loop
    /// iterations and its retries.
    pub delete_storage: Option<bool>,
    /// Default true. `false` is refused (400 `delete_logs_required`): an
    /// execution's logs always go with it.
    pub delete_logs: Option<bool>,
    /// Accepted for Kestra compatibility; egret keeps no metrics.
    pub delete_metrics: Option<bool>,
}

/// `GET …/executions/{id}/logs/download`'s query (package 7d D7): the
/// filters of `GET …/logs`, without its cursor and limit.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct LogDownloadQuery {
    /// Only lines of this task (the YAML's task `id`).
    pub task_id: Option<String>,
    /// Only lines of this task run.
    pub task_run_id: Option<Uuid>,
    /// Only lines at this level or above. The five names, upper case, compared
    /// case-sensitively; anything else is a 400.
    pub min_level: Option<LogLevel>,
}

/// `DELETE …/executions/{id}/logs`' query (package 7d D8): every given
/// filter must match (they are ANDed); none given deletes every line.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct DeleteLogsQuery {
    /// Only lines of this task (the YAML's task `id`).
    pub task_id: Option<String>,
    /// Only lines of this task run.
    pub task_run_id: Option<Uuid>,
    /// Only lines of this attempt, 0-based as `LogLineDto.attempt`.
    pub attempt: Option<i32>,
    /// Only lines at this level or above. The five names, upper case, compared
    /// case-sensitively; anything else is a 400.
    pub min_level: Option<LogLevel>,
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/executions/{id}",
    summary = "Delete execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        DeleteExecutionQuery,
    ),
    responses(
        (status = 204, description = "Deleted, with its loop iterations and retries, their task runs, logs and file index; with `deleteStorage` (the default) their stored files too. Executions its Flow triggers fired are kept, their link to it cleared. Nothing is killed: only an ended execution can be deleted."),
        (status = 400, description = "`delete_logs_required`: `deleteLogs=false` (an execution's logs always go with it); or a flag that is not `true`/`false`, or a malformed `{id}` (no code)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed. A flow in the trash or deleted does not matter.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_terminated`: the execution, or a loop iteration or retry of it, has not ended or still runs `afterExecution:` tasks; or its Flow triggers have not all heard it ended (try again in a minute). `has_dependents`: subflow children, replays or restarts into a new execution point at it; `details.executions` names up to 20, `details.total` counts them; delete them first. An execution a Flow trigger fired from it does not block: it is kept and its link to this execution is cleared. `not_a_root`: a loop iteration or retry; `details.root` is the execution to delete. Nothing is deleted.", body = DetailedErrorBody),
        (status = 500, description = "Internal error, including the file store failing: nothing was deleted, and the call can be repeated", body = egret_core::http::ErrorBody),
    ),
)]
/// Delete an ended execution and its family (package 7d D1-D4, D9; Kestra
/// `ExecutionController.delete`).
///
/// Every check is the worker's, under the execution's lock
/// ([`worker::delete_execution`](crate::worker::delete_execution), plan S5):
/// the route reads nothing but the permission and the query.
async fn delete_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    query: std::result::Result<
        Query<DeleteExecutionQuery>,
        axum::extract::rejection::QueryRejection,
    >,
) -> std::result::Result<StatusCode, ExecOpError> {
    require_exec(&st, &ctx, id, WF_MANAGE).await?;
    let Query(q) = query.map_err(|r| {
        ExecOpError::Core(Error::InvalidInput(format!(
            "deleteStorage, deleteLogs and deleteMetrics are true or false: {}",
            r.body_text()
        )))
    })?;
    let delete_storage = delete_flags(&q)?;
    delete_write(&st, &ctx, id, delete_storage).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The request-level half of a delete, shared by the single route and the
/// bulk routes: `deleteLogs=false` is refused (Q5: logs cascade with the row;
/// keeping them is not possible). Returns `deleteStorage` (default true).
fn delete_flags(q: &DeleteExecutionQuery) -> std::result::Result<bool, ExecOpError> {
    if q.delete_logs == Some(false) {
        return Err(ExecOpError::Coded(
            StatusCode::BAD_REQUEST,
            DELETE_LOGS_REQUIRED_CODE,
            "an execution's logs are always deleted with it in egret; omit deleteLogs or pass true"
                .to_string(),
        ));
    }
    Ok(q.delete_storage.unwrap_or(true))
}

/// The delete and its audit, with the single route's coded refusals. Every
/// check is the worker's, under the lock (plan S5); a foreign or missing id
/// is its `NotFound`, a 404.
async fn delete_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    delete_storage: bool,
) -> std::result::Result<(), ExecOpError> {
    let ws = ctx.workspace_id.0;
    let fs = crate::storage::current();
    let req = crate::worker::DeleteRequest {
        workspace: ws,
        id,
        delete_storage,
    };
    let done = match crate::worker::delete_execution(&st.db.pool, fs.as_deref(), req).await? {
        Ok(done) => done,
        Err(refused) => return Err(ExecOpError::from_delete_refusal(id, refused)),
    };
    // The names go in the detail: the row is gone, and the trail is the
    // only record left of what this id was (as `purge_flow`). No value.
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:delete",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({
            "namespace": done.namespace,
            "flow_key": done.flow_key,
            "state": done.state,
            "delete_storage": delete_storage,
            "executions": done.executions,
            "files": done.files,
            "detached": done.detached,
        }),
    ));
    Ok(())
}

/// Bulk pre-flight of a delete for one id: read-only. Existence and the
/// `workflow:manage` gate, then the worker's own refusal
/// ([`worker::delete_would_refuse`](crate::worker::delete_would_refuse): the
/// very function the write runs under its locks, rolled back), so a pass here
/// is not refused there. The `deleteLogs` rule is request-level, checked once
/// by the caller.
async fn delete_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ws: Uuid,
    id: Uuid,
) -> std::result::Result<(), bulk::Invalid> {
    use crate::worker::DeleteRefused as R;
    if let Err(e) = require_exec(st, ctx, id, WF_MANAGE).await {
        return Err(invalid_id(id, gate_reason(&ExecOpError::Core(e))));
    }
    match crate::worker::delete_would_refuse(&st.db.pool, ws, id).await {
        Ok(None) => Ok(()),
        Ok(Some(R::NotARoot { .. })) => Err(invalid_id(id, "not a root")),
        Ok(Some(R::NotIdle { .. } | R::ListenersPending)) => Err(invalid_id(id, "not terminated")),
        Ok(Some(R::HasDependents { .. })) => Err(invalid_id(id, "has dependents")),
        Err(Error::NotFound(_)) => Err(invalid_id(id, "not found")),
        Err(_) => Err(invalid_id(id, "could not be checked")),
    }
}

/// The delete and its audit for one execution, as a core error (what a bulk
/// apply reports). The caller has run [`delete_check`].
async fn delete_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    delete_storage: bool,
) -> EgretResult<()> {
    delete_write(st, ctx, id, delete_storage)
        .await
        .map_err(|e| match e {
            ExecOpError::Core(e) => e,
            ExecOpError::Coded(_, _, m) | ExecOpError::Detailed(_, _, m, _) => Error::Conflict(m),
        })
}

async fn delete_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    mut ids: Vec<Uuid>,
    q: &DeleteExecutionQuery,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    let delete_storage = delete_flags(q).map_err(BulkRouteError::Exec)?;
    // A repeated id would find its row gone on the second delete.
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    let ws = ctx.workspace_id.0;
    Ok(bulk::bulk_apply(
        ids,
        |id| delete_check(st, ctx, ws, id),
        |id| delete_apply(st, ctx, id, delete_storage),
    )
    .await?)
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/executions/by-ids",
    summary = "Delete executions by IDs",
    tag = "workflow",
    params(WorkspacePath, DeleteExecutionQuery),
    request_body = BulkIds,
    responses(
        (status = 200, description = "Every listed execution was deleted, each as the single route does (its family, logs and, with `deleteStorage`, files).", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was deleted: `delete_logs_required` (`deleteLogs=false`), `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, not yours to manage, not terminated, not a root or has dependents.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Delete several executions, all or none (package 7f; Kestra `DELETE /by-ids`).
async fn delete_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<DeleteExecutionQuery>,
    Json(body): Json<BulkIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    delete_bulk(&st, &ctx, body.ids, &q).await
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/executions/by-query",
    summary = "Delete executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery, DeleteExecutionQuery),
    responses(
        (status = 200, description = "Every matched execution was deleted.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was deleted: `delete_logs_required`, `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Delete every execution a filter matches, all or none (package 7f).
async fn delete_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Query(d): Query<DeleteExecutionQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    delete_bulk(&st, &ctx, ids, &d).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/labels",
    summary = "Set execution labels",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    request_body(
        content = Vec<LabelDto>,
        description = "The whole list the execution shows afterwards: it replaces the visible labels, the flow's included. Each key is a lower-case letter then letters, digits, `.`, `_`, `-` (a key the execution already shows may be sent back as it is); values are non-empty; at most 50 labels, keys of 128 and values of 1024 characters. `system.*` labels the execution has are kept whether sent or not; one sent must be unchanged."
    ),
    responses(
        (status = 200, description = "Its detail afterwards; `effective_labels` is the new list.", body = ExecutionDto),
        (status = 400, description = "`invalid_labels`, naming the label; or a body that is not a list of `{key, value}` (no code)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed. A flow in the trash or deleted does not matter.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_terminated`: it has not ended, or still runs `afterExecution:` tasks. Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Replace an ended execution's labels (package 7d D5; Kestra
/// `ExecutionController.setLabelsOnTerminatedExecution`).
async fn set_execution_labels(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: std::result::Result<Json<Vec<LabelDto>>, axum::extract::rejection::JsonRejection>,
) -> std::result::Result<Json<ExecutionDto>, ExecOpError> {
    labels_gate(&st, &ctx, id).await?;
    let Json(body) = body.map_err(|r| {
        ExecOpError::Core(Error::InvalidInput(format!(
            "the body is not a JSON list of `{{\"key\": …, \"value\": …}}`: {}",
            r.body_text()
        )))
    })?;
    let ws = ctx.workspace_id.0;
    labels_write(&st, &ctx, id, &to_labels(body)).await?;
    let detail = st.executions.get(ws, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

fn to_labels(body: Vec<LabelDto>) -> Vec<crate::models::Label> {
    body.into_iter()
        .map(|l| crate::models::Label {
            key: l.key,
            value: l.value,
        })
        .collect()
}

/// The authorisation of a labels edit: the execution exists in this workspace
/// and the caller may manage it (the per-object PDP). Shared by the single
/// route and the bulk check, so the two cannot drift.
async fn labels_gate(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> EgretResult<()> {
    require_exec(st, ctx, id, WF_MANAGE).await
}

/// Bulk pre-flight for one id: read-only, never writes. Everything the write
/// would refuse and can be known without the row lock -- foreign, missing or
/// denied (all `not found`), not ended, or labels that break D5's rules --
/// so a bulk call refuses before it changes anything. The reasons are fixed,
/// safe strings: no internal error text reaches the response.
async fn labels_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ws: Uuid,
    id: Uuid,
    labels: &[crate::models::Label],
) -> std::result::Result<(), bulk::Invalid> {
    let invalid = |reason: &str| bulk::Invalid {
        id: id.to_string(),
        reason: reason.to_string(),
    };
    // 404-not-403: a denied id is indistinguishable from a missing one.
    if let Err(e) = labels_gate(st, ctx, id).await {
        return Err(invalid(match e {
            Error::NotFound(_) | Error::Forbidden => "not found",
            _ => "could not be checked",
        }));
    }
    let row: Option<(String, String, Option<serde_json::Value>, bool, bool)> = sqlx::query_as(
        "SELECT state, source, labels, labels_replaced, \
                COALESCE(workflow.execution_is_idle(id), false) \
           FROM workflow.executions WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ws)
    .fetch_optional(&st.db.pool)
    .await
    .map_err(|_| invalid("could not be checked"))?;
    let Some((state, source, own_json, replaced, idle)) = row else {
        return Err(invalid("not found"));
    };
    // The same precondition the write enforces (one function), so a pass here
    // cannot be refused there.
    match crate::worker::labels_precondition(
        &state,
        idle,
        &source,
        own_json.as_ref(),
        replaced,
        labels,
    ) {
        Ok(_) => {}
        Err(crate::worker::LabelsRefused::NotIdle(_)) => return Err(invalid("not ended")),
        Err(crate::worker::LabelsRefused::Invalid(_)) => return Err(invalid("invalid labels")),
    }
    Ok(())
}

/// The write and its audit, with the single route's coded refusals.
async fn labels_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    labels: &[crate::models::Label],
) -> std::result::Result<(), ExecOpError> {
    let ws = ctx.workspace_id.0;
    let set = match crate::worker::set_execution_labels(&st.db.pool, ws, id, labels).await? {
        Ok(set) => set,
        Err(crate::worker::LabelsRefused::NotIdle(state)) => {
            return Err(ExecOpError::conflict(
                NOT_TERMINATED_CODE,
                format!(
                    "execution {id} is {state} or still has running tasks (afterExecution \
                     included); its labels can be edited once it has ended"
                ),
            ))
        }
        Err(crate::worker::LabelsRefused::Invalid(why)) => {
            return Err(ExecOpError::Coded(
                StatusCode::BAD_REQUEST,
                INVALID_LABELS_CODE,
                why,
            ))
        }
    };
    // Keys only: a label value can carry anything a person typed. The audit
    // follows the committed write.
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:labels",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({ "keys_before": set.keys_before, "keys_after": set.keys_after }),
    ));
    Ok(())
}

/// The label replacement and its audit for one execution, as a core error
/// (what a bulk apply reports). The caller has run [`labels_check`].
async fn labels_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    labels: &[crate::models::Label],
) -> EgretResult<()> {
    labels_write(st, ctx, id, labels)
        .await
        .map_err(op_error_to_core)
}

/// An operation's coded refusal as the core error a bulk apply reports.
fn op_error_to_core(e: ExecOpError) -> Error {
    match e {
        ExecOpError::Core(e) => e,
        ExecOpError::Coded(_, _, m) | ExecOpError::Detailed(_, _, m, _) => Error::InvalidInput(m),
    }
}

/// The reason a bulk pre-flight gives for a gate's refusal. Fixed strings:
/// no internal error text reaches the response. A denied id is
/// indistinguishable from a missing one (404-not-403).
fn gate_reason(e: &ExecOpError) -> &'static str {
    match e {
        ExecOpError::Core(Error::NotFound(_) | Error::Forbidden) => "not found",
        ExecOpError::Core(Error::InvalidInput(_)) => "loop iteration",
        ExecOpError::Coded(_, code, _) if *code == NOT_PAUSED_CODE => "not paused",
        _ => "could not be checked",
    }
}

fn invalid_id(id: Uuid, reason: &str) -> bulk::Invalid {
    bulk::Invalid {
        id: id.to_string(),
        reason: reason.to_string(),
    }
}

/// A bulk route's shared first steps: `workflow:manage`, then the cap.
async fn bulk_gate(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    count: usize,
) -> std::result::Result<(), BulkRouteError> {
    egret_core::authz::require(&*st.pdp, ctx, WF_MANAGE).await?;
    if count > bulk::MAX_BULK {
        return Err(Error::InvalidInput(format!(
            "too_many: at most {} ids per call",
            bulk::MAX_BULK
        ))
        .into());
    }
    Ok(())
}

/// `POST …/executions/labels/by-ids`' body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BulkLabelsByIds {
    /// At most 1000 execution ids.
    pub ids: Vec<Uuid>,
    /// The whole list each execution shows afterwards (as the single route).
    pub labels: Vec<LabelDto>,
}

/// A bulk route's refusal: the `400` listing every bad id, or a plain error.
enum BulkRouteError {
    Bulk(bulk::BulkError),
    Core(Error),
    /// A request-level refusal with its code (`delete_logs_required`).
    Exec(ExecOpError),
}

impl From<Error> for BulkRouteError {
    fn from(e: Error) -> Self {
        Self::Core(e)
    }
}

impl From<bulk::BulkError> for BulkRouteError {
    fn from(e: bulk::BulkError) -> Self {
        Self::Bulk(e)
    }
}

impl axum::response::IntoResponse for BulkRouteError {
    fn into_response(self) -> axum::response::Response {
        match self {
            Self::Bulk(b) => b.into_response(),
            Self::Core(e) => e.into_response(),
            Self::Exec(e) => e.into_response(),
        }
    }
}

async fn labels_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    labels: Vec<LabelDto>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    let ws = ctx.workspace_id.0;
    let labels = to_labels(labels);
    Ok(bulk::bulk_apply(
        ids,
        |id| labels_check(st, ctx, ws, id, &labels),
        |id| labels_apply(st, ctx, id, &labels),
    )
    .await?)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/labels/by-ids",
    summary = "Set labels on executions by IDs",
    tag = "workflow",
    params(WorkspacePath),
    request_body = BulkLabelsByIds,
    responses(
        (status = 200, description = "Every listed execution's labels were replaced.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, not yours to manage, not ended, or whose labels break the rules.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Replace the labels of several executions, all or none (package 7f).
async fn labels_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<BulkLabelsByIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    if body.ids.len() > bulk::MAX_BULK {
        return Err(Error::InvalidInput(format!(
            "too_many: at most {} ids per call",
            bulk::MAX_BULK
        ))
        .into());
    }
    labels_bulk(&st, &ctx, body.ids, body.labels).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/labels/by-query",
    summary = "Set labels on executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery),
    request_body(content = Vec<LabelDto>, description = "The whole list each matched execution shows afterwards."),
    responses(
        (status = 200, description = "Every matched execution's labels were replaced.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Replace the labels of every execution a filter matches, all or none (package 7f).
async fn labels_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Json(labels): Json<Vec<LabelDto>>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_MANAGE).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    labels_bulk(&st, &ctx, ids, labels).await
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/executions/{id}/logs/download",
    summary = "Download execution logs",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        LogDownloadQuery,
    ),
    responses(
        (status = 200, description = "One line per log line in id order, `<instant RFC 3339 UTC, ms> <LEVEL> <message>`, joined with `\\n`, as `<id>.log`. At most 100 000 lines; then the last line is `… truncated at 100000 lines`. `Cache-Control: no-cache` while the execution has not ended. While the execution runs, lines younger than the 2 s settle lag are left out (as in the paged log API); once it has ended, every committed line is served.", content_type = "text/plain", body = String),
        (status = 400, description = "A `min_level` that is not one of TRACE/DEBUG/INFO/WARN/ERROR, or a malformed `{id}`/`task_run_id`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// An execution's log as one text file (package 7d D7; Kestra
/// `LogController.download`). Authorisation is exactly `GET …/logs`'.
async fn download_execution_logs(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<LogDownloadQuery>,
) -> EgretResult<axum::response::Response> {
    require_exec(&st, &ctx, id, WF_READ).await?;
    let ws = ctx.workspace_id.0;
    // Existence and ownership: a foreign id is a 404 before any line is read.
    let status = st.executions.log_status(ws, id).await?;
    let filter = crate::logs::LogFilter {
        task_id: q.task_id,
        task_run_id: q.task_run_id,
        attempt: None,
        min_level: q.min_level,
    };
    let body =
        axum::body::Body::from_stream(log_download(st.logs.clone(), ws, id, filter, !status.idle));
    let mut res = axum::response::Response::new(body);
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{id}.log\""))
            .expect("a uuid is a valid header value"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // D7: an execution still writing lines must not be served from a cache.
    if !status.idle {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    Ok(res)
}

/// The download's body (plan S11): batches of `LOG_DOWNLOAD_BATCH` lines in
/// id order, joined with `\n`, no trailing newline; at most
/// `LOG_DOWNLOAD_MAX_LINES` lines, counted across batches, then
/// `truncated_line()` only when there were more. While `running`, the read stops
/// at the settle watermark (`LogRepo::download_batch`). A database error ends the
/// stream with an error, so the client's download fails rather than ending
/// short.
fn log_download(
    repo: LogRepo,
    ws: Uuid,
    id: Uuid,
    filter: crate::logs::LogFilter,
    running: bool,
) -> impl futures_util::Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static {
    use crate::logs::{download_line, truncated_line, LOG_DOWNLOAD_BATCH, LOG_DOWNLOAD_MAX_LINES};
    struct Cursor {
        repo: LogRepo,
        ws: Uuid,
        id: Uuid,
        filter: crate::logs::LogFilter,
        running: bool,
        after: Option<i64>,
        served: i64,
        done: bool,
    }
    let start = Cursor {
        repo,
        ws,
        id,
        filter,
        running,
        after: None,
        served: 0,
        done: false,
    };
    futures_util::stream::unfold(start, |mut c| async move {
        if c.done {
            return None;
        }
        // One more than the cap is read, to know whether to say "truncated".
        let want = (LOG_DOWNLOAD_MAX_LINES + 1 - c.served).min(LOG_DOWNLOAD_BATCH);
        let batch = match c
            .repo
            .download_batch(c.ws, c.id, &c.filter, c.after, want, c.running)
            .await
        {
            Ok(batch) => batch,
            Err(e) => {
                // hyper drops the connection and logs at most at debug: say
                // it here, as a file download's `NamedErrors` does.
                tracing::error!(execution = %c.id, error = %e, "a log download failed mid-body");
                c.done = true;
                return Some((Err(std::io::Error::other(e.to_string())), c));
            }
        };
        let mut chunk = String::new();
        for line in &batch {
            if c.served == LOG_DOWNLOAD_MAX_LINES {
                chunk.push('\n');
                chunk.push_str(&truncated_line());
                c.done = true;
                break;
            }
            if c.served > 0 {
                chunk.push('\n');
            }
            chunk.push_str(&download_line(line));
            c.served += 1;
            c.after = Some(line.id);
        }
        if (batch.len() as i64) < want {
            c.done = true;
        }
        (!chunk.is_empty()).then(|| (Ok(bytes::Bytes::from(chunk)), c))
    })
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/executions/{id}/logs",
    summary = "Delete execution logs",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        DeleteLogsQuery,
    ),
    responses(
        (status = 204, description = "The matching lines are deleted; a line written after this call stays. Allowed while the execution runs."),
        (status = 400, description = "A `min_level` that is not one of TRACE/DEBUG/INFO/WARN/ERROR, or a malformed `{id}`/`task_run_id`/`attempt`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Delete an execution's log lines by filter (package 7d D8, Q6; Kestra
/// `LogController.deleteFromExecution`).
async fn delete_execution_logs(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<DeleteLogsQuery>,
) -> EgretResult<StatusCode> {
    require_exec(&st, &ctx, id, WF_MANAGE).await?;
    let ws = ctx.workspace_id.0;
    // Existence and ownership, as the read: a foreign id is a 404 (S13: the flow is not looked at).
    st.executions.log_status(ws, id).await?;
    let filter = crate::logs::LogFilter {
        task_id: q.task_id.clone(),
        task_run_id: q.task_run_id,
        attempt: q.attempt,
        min_level: q.min_level,
    };
    let deleted = st.logs.delete_for_execution(ws, id, &filter).await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:logs_delete",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({
            "task_id": q.task_id,
            "task_run_id": q.task_run_id,
            "attempt": q.attempt,
            "min_level": q.min_level.map(LogLevel::as_str),
            "deleted": deleted,
        }),
    ));
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Executions: the WRITE surface (W10 Task 5) ----------
//
// The first writes in this subsystem. Everything above is a read; until this
// task the only way to start an execution in production was the unauthenticated
// webhook (`crate::webhook_routes`), which is why the UI had nothing to press.
//
// ```text
// POST /api/ws/{workspace}/workflows/flows/{id}/executions   start
// POST /api/ws/{workspace}/workflows/flows/{id}/executions/validate  check inputs, store nothing
// POST /api/ws/{workspace}/workflows/executions/{id}/resume  resume a pause
// POST /api/ws/{workspace}/workflows/executions/{id}/replay  run it again
// POST /api/ws/{workspace}/workflows/executions/{id}/kill    kill it
// ```
//
// **All four are [`WF_MANAGE`], and the test that says so is a `:read`-only
// holder.** Task 4 proved the read gate with a `:manage`-only holder, because a
// caller with no grants at all is refused by a handler that checks nothing
// (Cedar refuses by default) and so cannot tell the two apart. The mirror image
// is what a write endpoint needs: a `:read` holder is exactly the principal who
// SUCCEEDS if the gate is dropped to `WF_READ` or removed, so
// `workflow_read_alone_cannot_start_resume_or_replay` fails when the claim is
// false and passes only when it is true.
//
// Kill came later, with the kill package (see [`kill_execution`]).
//
// # Which source an execution runs
//
// The DRAFT row's `source` (`workflow.flows.source`), which is the third site
// to take that decision and the first that had a choice: `worker::subflow`'s
// resolver and `crate::webhook_routes` both already read it, and
// `subflow::resolve`'s doc records the binding reason — *a parent and its child
// must not disagree about which version of the world they are in*. A start
// route reading `flow_versions` would run a published parent against a draft
// `Subflow` child. The cost is stated there and is unchanged here: an author
// editing a draft changes what a start button runs, with no publish in between.
//
// **The consequence for REFERENCES, which fix round 1 found unrecorded.**
// Publish resolves each of the six `RefKind`s and rewrites the resolved id into
// the snapshot; a draft start runs the un-rewritten source, so any handler that
// needs the rewritten id is handed the author's name instead. Measured, and
// deliberately narrower than "a start can only run reference-free flows":
//
// * **Exactly one handler of the eight** in `worker/handlers/` parses a spec
//   field as a UUID. `handlers::sql` refuses with *"an execution whose source
//   still holds the author's name was started from unresolved source"*
//   (`handlers/sql.rs:294`), so a flow whose `egret.sql` task names its
//   `database:` by name **starts** and then **that task fails**. The refusal is
//   at the task, not at this route — §6.2's rigidity survives, by that
//   mechanism and not by the executor never holding an unresolved id.
// * **A `Subflow` reference is unaffected**, which is why the general sentence
//   would have been false: `subflow::resolve` resolves by `(namespace, flowId)`
//   against the draft table at run time and never reads a rewritten id.
//
// Recorded in `docs/{en,vi}/specs/2026-09-01-workflow-programme-design.md`
// §6.1, whose schema line claimed a `flow_version_id` column that has never
// existed (**0** occurrences across `migrations/`; control `flow_key` at
// `0134:32`).
//
// # Kill
//
// `POST .../executions/{id}/kill` shipped with the kill package. Why it was
// held back at first, and what answered each of the seven obstacles recorded
// here before, is `docs/en/specs/2026-10-17-workflow-kill-and-exit-design.md`
// §1's table; the route is [`kill_execution`], the transaction
// `worker::kill`.

/// `POST .../flows/{id}/executions`'s body. Optional in whole: a flow with no
/// `inputs:` is started with `{}` and a caller should not have to send a body
/// to say so.
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct StartExecutionRequest {
    /// The flow's `inputs:`, as a JSON **object**.
    ///
    /// **A non-object is REFUSED (400), not coerced.**
    /// [`worker::start_execution_with_trigger`](crate::worker::start_execution_with_trigger)
    /// writes `{}` for anything that is not an object, which is right for a
    /// webhook (whose inputs are rendered, never supplied) and wrong for an API
    /// caller: it would turn `"inputs": [1, 2]` into a silently empty start, and
    /// the author would look for their values in the render context and not find
    /// them. The guard is therefore two-sided and its test is too — `[1,2]` must
    /// 400 **and** an absent body and `{}` must both start — because a guard
    /// that only refuses is indistinguishable from one that refuses everything.
    #[serde(default)]
    pub inputs: Option<serde_json::Value>,
}

/// **The one gate every write that RUNS a flow passes through** — workspace
/// scoping, the trash, and both doors a flow can be switched off by.
///
/// # It is one function because two copies already diverged
///
/// Fix round 1, shipped over-acceptance. `start_flow_execution` closed all
/// three and `replay_execution` closed **none** of them: measured as 7
/// occurrences of `deleted_at|disabled` inside the first handler and **0**
/// inside the second, and probed live on one flow — `start` answered **404**
/// where `replay` answered **201**, linking the replacement to a flow that was
/// both trashed and disabled. Replay walked around every door start had just
/// built.
///
/// The fix is not "remember to add the checks to replay too". It is that there
/// is now **one** place to add a door to, and a route that wants to run a flow
/// cannot reach one without coming through here —
/// `replay_closes_the_same_three_doors_start_does` drives both routes over the
/// same fixtures so a fourth door added to one is added to both or the test
/// says so.
///
/// # The sentence that used to be here was false, and the rule it cost
///
/// It read: *"It agrees with `worker::subflow::resolve`, which closes the same
/// two doors in SQL — a flow egret will not start from an API is a flow egret
/// will not reach as a `Subflow` target either."* **`resolve` did not close the
/// same two doors.** Its SQL tests `deleted_at IS NULL AND state <> 'disabled'`
/// — the trash and the **column** — and it never parses the YAML, so
/// `disabled: true` was honoured here and nowhere on the subflow path.
/// Measured: `.disabled` occurred **0** times under `src/worker/` (positive
/// control: `.namespace`, 11 occurrences across 4 files). The failure was
/// concrete — an operator writes `disabled: true`, this route answers 409, and a
/// sibling flow naming that flow as a `Subflow` target ran it.
///
/// **What is true now**, after W10 Task 5 fix round 2: all three doors are
/// closed on both paths, but by **different code in different places**.
/// `resolve` closes the trash and the column in SQL; `subflow::spawn_one`
/// closes the YAML door after `spec::parse`, because `disabled:` is not a
/// column and no predicate can reach it. Each of the three has a test of its
/// own in `tests/worker.rs` — they had **none** before, and deleting either SQL
/// predicate left `--test worker` green.
///
/// **THE RULE, stated here because this is where the next person will write the
/// next such sentence: if your comment asserts what a DIFFERENT function does,
/// that assertion needs its own test, in that function.** A claim about your
/// own code is checked by the tests around it. A claim about somebody else's is
/// checked by nothing at all, and it is read as licence not to look. This is the
/// fourth time in this package that a correct decision was defended by a false
/// mechanism and the first where the false mechanism was a claim about another
/// component — which is the variety that survives review longest, because it
/// reads like a cross-reference rather than an assertion.
///
/// **Refusals, and why each has the status it has**
///
/// * **404** — no such flow in this workspace, or it is in the trash.
///   Indistinguishable from an id that never existed, because a 409 would
///   confirm the id is real.
/// * **400** — the flow's stored source does not parse, so the YAML door
///   cannot be evaluated at all. For `replay` this is a refusal about the
///   **draft**, not about the frozen source it would have run; the two are
///   different strings and only the draft can answer "is this flow switched
///   off right now".
/// * **409** — disabled, by either door.
async fn startable_flow(
    st: &WorkflowState,
    ws: Uuid,
    flow_id: Uuid,
) -> EgretResult<crate::repo::FlowRow> {
    let flow = live_flow(st, ws, flow_id).await?;
    // The hidden flow of a dbt job starts from its schedule, or through the dbt run API
    // (`dbt:job:run`): a manual start, replay or restart here would skip the job's own
    // overlap, concurrency and permission rules.
    if flow.managed_by.is_some() {
        return Err(Error::Conflict(crate::repo::FLOW_SYSTEM_MANAGED.into()));
    }
    // **Both doors a flow can be switched off by.** The `state` column is
    // honoured here, though nothing writes it yet; `disabled: true` is the
    // YAML's. The runtime switch is per trigger, not per flow
    // (`workflow.disabled_triggers`).
    let parsed = parse(&flow.source)
        .map_err(|e| Error::InvalidInput(format!("the flow does not parse: {}", e.message)))?;
    if parsed.disabled || flow.state == "disabled" {
        return Err(Error::Conflict(
            "Cannot execute flow: flow is disabled.".into(),
        ));
    }
    Ok(flow)
}

/// [`startable_flow`]'s first half: the flow in this workspace and not in the
/// trash, or 404. A disabled flow passes.
async fn live_flow(
    st: &WorkflowState,
    ws: Uuid,
    flow_id: Uuid,
) -> EgretResult<crate::repo::FlowRow> {
    // `FlowRepo::get` carries the workspace predicate, so a foreign id is a
    // `NotFound` here and never a 403 -- the `chart_id` class this package
    // keeps guarding against.
    let flow = st.repo.get(ws, flow_id).await?;
    // **`FlowRepo::get` does NOT filter `deleted_at`** -- its own doc says so,
    // and `get_flow` deliberately still serves a trashed draft so the UI can
    // show what is in the trash. Running one is different.
    if flow.deleted_at.is_some() {
        return Err(Error::NotFound("flow".into()));
    }
    Ok(flow)
}

/// Package 7c D9: pause, resume and validate-resume refuse an execution whose
/// flow is in the trash or deleted for good (or that names no flow) with 404,
/// as 7a does. A disabled flow does not matter: stopping or finishing a run of
/// one is safe, and Kestra checks neither (§5 divergence 3).
async fn live_flow_of(
    st: &WorkflowState,
    ws: Uuid,
    detail: &crate::repo::ExecutionDetail,
) -> EgretResult<()> {
    let flow_id = detail
        .execution
        .flow_id
        .ok_or_else(|| Error::NotFound("flow".into()))?;
    live_flow(st, ws, flow_id).await.map(|_| ())
}

/// **The doors a run of the flow passes, for an operation that runs tasks
/// again** -- restart and a task run's state change (spec D24, final review
/// I1). Replay passes the same two (`replay_execution`):
///
/// - the flow's current state ([`startable_flow`]): a trashed flow, or one
///   whose execution names no flow any more (purged), is 404; a disabled one
///   is 409;
/// - the `egret.sql` creator gate (`sql_principal::check_start`, door 2):
///   the caller re-runs the creator's SQL under the creator's identity, so
///   on a flow that runs `egret.sql` only its creator may.
///
/// `source` is what is judged: the source that runs again -- the frozen one
/// for an in-place restart and a state change, the chosen one for a restart
/// into a new execution (package 7b, D8). A loop iteration is left to the
/// worker, which refuses it naming its root before anything runs. Change
/// status runs no task and passes neither door.
async fn rerun_gate(
    st: &WorkflowState,
    ws: Uuid,
    caller: Uuid,
    detail: &crate::repo::ExecutionDetail,
    source: &str,
) -> EgretResult<()> {
    if detail.execution.loop_index.is_some() {
        return Ok(());
    }
    let flow_id = detail
        .execution
        .flow_id
        .ok_or_else(|| Error::NotFound("flow".into()))?;
    let _ = startable_flow(st, ws, flow_id).await?;
    let flow = parse(source)
        .map_err(|e| Error::InvalidInput(format!("the flow does not parse: {}", e.message)))?;
    let mut conn = st
        .db
        .pool
        .acquire()
        .await
        .map_err(|e| Error::Internal(anyhow::Error::new(e)))?;
    crate::worker::sql_principal::check_start(&mut conn, &flow, Some(flow_id), source, Some(caller))
        .await
}

/// The `inputs` object a start will actually run with.
///
/// Split out so the refusal has one site and both routes that need the empty
/// default agree on what it is.
fn start_inputs(body: Option<Json<StartExecutionRequest>>) -> EgretResult<serde_json::Value> {
    match body.and_then(|Json(b)| b.inputs) {
        None | Some(serde_json::Value::Null) => Ok(serde_json::json!({})),
        Some(v) if v.is_object() => Ok(v),
        Some(v) => Err(Error::InvalidInput(format!(
            "inputs must be a JSON object, not {}",
            match v {
                serde_json::Value::Array(_) => "an array",
                serde_json::Value::String(_) => "a string",
                serde_json::Value::Bool(_) => "a boolean",
                _ => "a number",
            }
        ))),
    }
}

/// `POST .../flows/{id}/executions` as `multipart/form-data` (W9a spec §7.1,
/// Kestra's shape) -- the schema is for the OpenAPI document only; the
/// handler reads the parts one by one and never builds this type.
///
/// **Each part is named by an input id.** A part with a file name is that
/// `FILE` input's file: it is streamed to
/// `kestra:///{namespace}/{flow}/executions/{execution}/inputs/{input}/{file name}`
/// and the input's value is that URI. Any other part is a text value. A part
/// naming no declared input, or one named twice, is refused naming it.
///
/// The values are `format: binary` (fix round 1, M3), so a generated client
/// types a part as a file (`Blob`) rather than JSON. A text part is a binary
/// value too on the wire: multipart carries bytes either way.
pub struct StartExecutionMultipart(pub std::collections::BTreeMap<String, String>);

impl utoipa::PartialSchema for StartExecutionMultipart {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
        ObjectBuilder::new()
            .description(Some(
                "`POST .../flows/{id}/executions` as `multipart/form-data`. **Each part is \
                 named by an input id.** A part with a file name is that `FILE` input's file: \
                 it is streamed to \
                 `kestra:///{namespace}/{flow}/executions/{execution}/inputs/{input}/{file name}` \
                 and the input's value is that URI. Any other part is a text value. A part \
                 naming no declared input, or one named twice, is refused naming it. One start \
                 carries at most `workflow.storage.max_file_bytes` + 1 MiB in total.",
            ))
            .additional_properties(Some(
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary))),
            ))
            .into()
    }
}

impl utoipa::ToSchema for StartExecutionMultipart {}

/// The JSON body's cap on the start route: axum's own default, unchanged by
/// W9a. The multipart cap is [`multipart_body_limit`].
const MAX_JSON_START_BODY_BYTES: usize = 2 * 1024 * 1024;

/// One text part's cap. A text part is held in memory whole -- unlike a file,
/// which is streamed -- so it has a cap of its own, far below the body's.
pub const MAX_TEXT_PART_BYTES: usize = 1024 * 1024;

/// An error response in [`egret_core::http::ErrorBody`]'s shape, for the
/// statuses `egret_core::Error` has no variant for (413, 503).
pub(crate) fn refuse(status: StatusCode, error: String) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    (
        status,
        Json(egret_core::http::ErrorBody {
            error,
            code: None,
            details: None,
        }),
    )
        .into_response()
}

fn core_refusal(e: Error) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    e.into_response()
}

/// A start's or a replay's JSON body, or `None` for none.
///
/// The JSON body keeps axum's 2 MiB: the routes' own limit is off
/// (`DefaultBodyLimit::disable` in [`management_router`]) so that the
/// multipart branch can follow `max_file_bytes`, and a JSON body is buffered
/// whole, so it must not inherit that.
#[allow(clippy::result_large_err)]
async fn read_json_body(
    st: &WorkflowState,
    req: axum::extract::Request,
) -> std::result::Result<Option<StartExecutionRequest>, axum::response::Response> {
    use axum::extract::FromRequest as _;
    let req = req
        .map(|b| axum::body::Body::new(http_body_util::Limited::new(b, MAX_JSON_START_BODY_BYTES)));
    // **No `Content-Type` is JSON** (controller decision on W9a Task 7's
    // concern 2). `Option<Json>` alone reads a headerless request as "no
    // body" and would start a headerless JSON body with `{}` -- and the
    // client orval generates for this route's two content types sends no
    // `Content-Type`. So a headerless body is read as JSON: empty is `{}`
    // as before, anything else is parsed (and refused if it is not JSON).
    // An explicit type that is neither JSON nor multipart stays 415 --
    // and a browser's `fetch` labels a string body `text/plain`, so the
    // web UI says `application/json` itself (W7a Task 8, `RunFlow.tsx`).
    let req = if req.headers().contains_key(axum::http::header::CONTENT_TYPE) {
        req
    } else {
        let (mut parts, body) = req.into_parts();
        // Only the limit is a 413 (fix round 1, M2); a body that fails to
        // arrive is the request's, a 400.
        let bytes = axum::body::to_bytes(body, usize::MAX).await.map_err(|e| {
            if is_length_limit(&e) {
                refuse(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("the JSON body is over {MAX_JSON_START_BODY_BYTES} bytes"),
                )
            } else {
                refuse(
                    StatusCode::BAD_REQUEST,
                    format!("the request body could not be read: {e}"),
                )
            }
        })?;
        if !bytes.is_empty() {
            parts.headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
        }
        axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes))
    };
    let body = Option::<Json<StartExecutionRequest>>::from_request(req, st)
        .await
        .map_err(axum::response::IntoResponse::into_response)?;
    Ok(body.map(|Json(b)| b))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/{id}/executions",
    summary = "Start a flow execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    request_body(
        description = "The flow's `inputs`. **JSON** (`StartExecutionRequest`, at most 2 MiB): a `FILE` input's value must be a `kestra://` URI readable from the execution being created -- in practice one a `Subflow`, a `Flow` trigger or a replay passes on; any other string is refused naming the input. **`multipart/form-data`** (`StartExecutionMultipart`; one start carries at most `workflow.storage.max_file_bytes` + 1 MiB in total, and each part's headers at most 64 KiB): each part is named by an input id; a part with a file name is that `FILE` input's file (its `allowedFileExtensions` enforced, at most `max_file_bytes`), stored as `inputs/{input}/{file name}` of the new execution; any other part is a text value (at most 1 MiB). **A multipart caller must build the body itself** as a `FormData` (one entry per input id, a `File`/`Blob` for each `FILE` input) and send it with the browser's own `multipart/form-data; boundary=…` header: the generated client serialises this operation's `data` with `JSON.stringify` and sets no `Content-Type`, which reaches the JSON branch.",
        content(
            (StartExecutionRequest = "application/json"),
            (StartExecutionMultipart = "multipart/form-data"),
        ),
    ),
    responses(
        (status = 201, description = "The execution was created and driven as far as it goes without a worker; the body is its detail, read back after the start committed. Its uploaded files and its row were committed in one transaction.", body = ExecutionDto),
        (status = 400, description = "`inputs` is not a JSON object; the flow's stored source does not parse or plan, or uses a task type this deployment does not serve; a declared input is refused by the start check (the first one in declared order, in Kestra's words: `Missing required input:<id>` for a required input with no value and no default, or ``Invalid value for input `<id>`. Cause: <cause>`` for a value that does not parse as its `type` -- a BOOL accepts only `true`/`false` -- or breaks its `validator`, `min`/`max`, `after`/`before`, `values`, or its literal `defaults` does; an input disabled by `dependsOn` is not checked); a `FILE` input's value is not a readable `kestra://` URI or its extension is not allowed; a multipart part names no declared input, names one twice, carries a file for a non-`FILE` input, or has a file name no storage URI can hold; or egret has no internal storage (`[storage]`) for an upload. The message names the input; or a flow `check` with `BLOCK_EXECUTION` fails, in which case the message is `blocked by flow check: <messages>`.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough** — starting an execution is a write; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace, or it is in the trash. **A flow belonging to another workspace answers exactly this**, indistinguishably from one that never existed.", body = egret_core::http::ErrorBody),
        (status = 409, description = "The flow is disabled — by its `state` column or by its own YAML's `disabled: true`; or the flow is managed by egret (the flow of a dbt job schedule): `code: flow_system_managed`, start the job from the dbt API instead", body = egret_core::http::ErrorBody),
        (status = 413, description = "An uploaded file is over `workflow.storage.max_file_bytes` (the message names the input and the cap), a text part is over 1 MiB, or the JSON body is over 2 MiB. Nothing is created.", body = egret_core::http::ErrorBody),
        (status = 415, description = "A `Content-Type` that is neither `application/json` nor `multipart/form-data`. A request with no `Content-Type` is read as JSON (an empty body is `{}`).", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
        (status = 503, description = "Internal storage failed while an uploaded file was being stored. Nothing is created; the request can be retried.", body = egret_core::http::ErrorBody),
    ),
)]
#[allow(clippy::result_large_err)]
async fn start_flow_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    req: axum::extract::Request,
) -> std::result::Result<(StatusCode, Json<ExecutionDto>), axum::response::Response> {
    require_flow(&st, &ctx, id, WF_MANAGE)
        .await
        .map_err(core_refusal)?;
    // Scoping, the trash and both disabled doors, in the one place `replay`
    // also has to come through -- see [`startable_flow`] for the over-acceptance
    // that made it a function instead of a run of `if`s in this handler.
    // Before the body is read: a refused start stores nothing.
    let flow = startable_flow(&st, ctx.workspace_id.0, id)
        .await
        .map_err(core_refusal)?;
    let execution_id = if is_multipart(req.headers()) {
        start_multipart(&st, ctx.workspace_id.0, ctx.principal.user_id.0, &flow, req).await?
    } else {
        let body = read_json_body(&st, req).await?;
        let inputs = start_inputs(body.map(Json)).map_err(core_refusal)?;
        // **`start_execution`, not a second creation path.** The webhook calls
        // `start_execution_with_trigger` because it HAS a trigger record; an
        // API start has none, and `start_execution` is that function with
        // `None` already written in. A FILE input given here is checked by
        // `start_execution_in` (`storage::inputs::check_file_inputs`).
        crate::worker::start_execution_by(
            &st.db.pool,
            ctx.workspace_id.0,
            Some(flow.id),
            &flow.source,
            inputs,
            ctx.principal.user_id.0,
        )
        .await
        .map_err(core_refusal)?
    };
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_execution:start",
        "workflow_execution",
        Some(execution_id.to_string()),
        serde_json::json!({
            "flow_id": flow.id,
            "namespace": flow.namespace,
            "flow_key": flow.flow_id,
        }),
    ));
    // Read back rather than assembled from what was just written: the start
    // drives `advance()` to a fixed point inside its own transaction, so a
    // flow with no runnable task is already terminal by the time this returns
    // and a DTO built from `"CREATED"` would be a guess that is usually wrong.
    let detail = st
        .executions
        .get(ctx.workspace_id.0, execution_id)
        .await
        .map_err(core_refusal)?;
    Ok((
        StatusCode::CREATED,
        Json(ExecutionDto::new(
            detail,
            true,
            st.trigger_flags.worker_enabled,
        )),
    ))
}

/// One error of one input in `ValidateInputsDto` -- Kestra's `ApiInputError`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputErrorDto {
    /// The start check's message, in Kestra's form: ``Invalid value for input
    /// `<id>`. Cause: <cause>``, `Missing required input:<id>`, or
    /// `Invalid condition: <msg>`. A MULTISELECT with several bad elements has
    /// one line per element, joined by `\n`, as the start's 400 has.
    #[schema(example = "Invalid value for input `n`. Cause: it must be more than `1`")]
    pub message: String,
    /// The input's definition is broken, not its value: a `dependsOn.condition`
    /// or a SELECT / MULTISELECT `expression` failed to render.
    pub render_error: bool,
}

/// One declared input in `ValidateInputsDto` -- Kestra's `ApiInputAndValue`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputValidationDto {
    /// The input's definition as the flow's YAML declares it.
    #[schema(value_type = Object, example = json!({"id": "n", "type": "INT", "min": 1}))]
    pub input: serde_json::Value,
    /// The value the start would see: the parsed value, a literal default's,
    /// or, on an error, the value as posted; `null` when there is none. **A
    /// SECRET input's value is always `******`**, never the clear text. A
    /// `FILE` input's is what was posted (nothing is uploaded or checked for
    /// readability here).
    pub value: serde_json::Value,
    /// `false` when `dependsOn` disables the input: its errors are listed but
    /// a start would not report them.
    pub enabled: bool,
    /// The value came from `defaults` or `autoSelectFirst`.
    pub is_default: bool,
    /// Empty when the input is valid.
    pub errors: Vec<InputErrorDto>,
}

/// `POST .../flows/{id}/executions/validate`'s answer -- Kestra's
/// `ApiValidateExecutionInputsResponse`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[schema(example = json!({
    "id": "hello",
    "namespace": "company.team",
    "inputs": [
        {"input": {"id": "n", "type": "INT", "min": 1}, "value": "0", "enabled": true,
         "isDefault": false,
         "errors": [{"message": "Invalid value for input `n`. Cause: it must be more than `1`",
                     "renderError": false}]},
        {"input": {"id": "token", "type": "SECRET"}, "value": "******", "enabled": true,
         "isDefault": false, "errors": []}
    ],
    "checks": []
}))]
pub struct ValidateInputsDto {
    /// The flow's `id:` (its key, not the draft's UUID).
    pub id: String,
    pub namespace: String,
    /// Every declared input, in declared order (a repeated id keeps its first
    /// declaration), disabled ones included.
    pub inputs: Vec<InputValidationDto>,
    /// The flow's `checks:`; always empty here -- validate-inputs does not
    /// evaluate them (checks are enforced at execution start).
    #[schema(value_type = Vec<Object>)]
    pub checks: Vec<serde_json::Value>,
}

/// Each declared input's definition as the YAML spells it, by id (the first
/// declaration of a repeated id), so the answer echoes what the author wrote
/// rather than egret's model of it.
fn declared_inputs(source: &str) -> std::collections::HashMap<String, serde_json::Value> {
    let mut out = std::collections::HashMap::new();
    let Ok(doc) = serde_norway::from_str::<serde_json::Value>(source) else {
        return out;
    };
    for input in doc
        .get("inputs")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(id) = input.get("id").and_then(serde_json::Value::as_str) {
            out.entry(id.to_string()).or_insert_with(|| input.clone());
        }
    }
    out
}

/// Package 7c D8: the `onResume` entries of the task `task_id` as the YAML
/// spells them, by id (the first of a repeated id) -- [`declared_inputs`] for
/// a `Pause`. The first object at any depth whose `id` is `task_id` and that
/// holds an `onResume` array is the one; `None` or no match is empty.
fn declared_resume_inputs(
    source: &str,
    task_id: Option<&str>,
) -> std::collections::HashMap<String, serde_json::Value> {
    fn find<'a>(v: &'a serde_json::Value, id: &str) -> Option<&'a Vec<serde_json::Value>> {
        match v {
            serde_json::Value::Object(m) => {
                if m.get("id").and_then(serde_json::Value::as_str) == Some(id) {
                    if let Some(list) = m.get("onResume").and_then(serde_json::Value::as_array) {
                        return Some(list);
                    }
                }
                m.values().find_map(|c| find(c, id))
            }
            serde_json::Value::Array(items) => items.iter().find_map(|c| find(c, id)),
            _ => None,
        }
    }
    let mut out = std::collections::HashMap::new();
    let Some(task_id) = task_id else {
        return out;
    };
    let Ok(doc) = serde_norway::from_str::<serde_json::Value>(source) else {
        return out;
    };
    for input in find(&doc, task_id).into_iter().flatten() {
        if let Some(id) = input.get("id").and_then(serde_json::Value::as_str) {
            out.entry(id.to_string()).or_insert_with(|| input.clone());
        }
    }
    out
}

/// The validate answer for `posted` against `inputs` (a flow's `inputs:` or
/// a `Pause`'s `onResume`), rendered against `flow`: the start check
/// ([`crate::worker::input_outcomes_for`]), every input listed, SECRET
/// values masked (review M6). `declared` is each input as the YAML spells
/// it, by id.
fn inputs_answer(
    mut declared: std::collections::HashMap<String, serde_json::Value>,
    flow: &crate::models::Flow,
    inputs: &[crate::models::Input],
    posted: &serde_json::Value,
) -> ValidateInputsDto {
    let types: std::collections::HashMap<&str, &crate::models::Input> =
        inputs.iter().rev().map(|i| (i.id.as_str(), i)).collect();
    let inputs = crate::worker::input_outcomes_for(flow, inputs, posted)
        .into_iter()
        .map(|o| {
            let model = types.get(o.id.as_str()).copied();
            let input = declared.remove(&o.id).unwrap_or_else(|| {
                model
                    .and_then(|i| serde_json::to_value(i).ok())
                    .unwrap_or(serde_json::Value::Null)
            });
            let value = o.seen.or(o.value).unwrap_or(serde_json::Value::Null);
            let secret =
                model.is_some_and(|i| matches!(i.r#type, crate::models::InputType::Secret));
            let value = if secret && !value.is_null() {
                serde_json::Value::from(crate::secret_inputs::MASK)
            } else {
                value
            };
            let errors = if o.errors.is_empty() {
                Vec::new()
            } else {
                vec![InputErrorDto {
                    message: o.errors.join("\n"),
                    render_error: o.render_error,
                }]
            };
            InputValidationDto {
                input,
                value,
                enabled: o.enabled,
                is_default: o.is_default,
                errors,
            }
        })
        .collect();
    ValidateInputsDto {
        id: flow.id.clone(),
        namespace: flow.namespace.clone(),
        inputs,
        checks: Vec::new(),
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/flows/{id}/executions/validate",
    summary = "Validate an execution's inputs",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Flow id"),
    ),
    request_body(
        description = "The inputs a start would be given, as `StartExecutionRequest` (JSON, at most 2 MiB; an absent body is `{}`). A `FILE` input's value is its file name or URI only: nothing is uploaded.",
        content((StartExecutionRequest = "application/json")),
    ),
    responses(
        (status = 200, description = "**Always 200 when the flow can be started**, valid or not: every declared input of the flow's draft, in declared order, with the start check's errors (Kestra's validate shape). The check is the start's own (`required`, the type, `validator`, `min`/`max`, `after`/`before`, `values`, literal `defaults`, `dependsOn`), but it lists every input instead of stopping at the first, and an input disabled by `dependsOn` is listed with `enabled: false`. A `FILE` input's readability is not checked. **Nothing is stored**: no execution, no upload, no audit record. A SECRET input's `value` is `******`.", body = ValidateInputsDto),
        (status = 400, description = "The body is not a JSON object, `inputs` is not a JSON object, or the flow's stored source does not parse.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission (the start's), or the workflows module is disabled for this workspace.", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such flow in this workspace, or it is in the trash, as the start answers.", body = egret_core::http::ErrorBody),
        (status = 409, description = "The flow is disabled, as the start answers.", body = egret_core::http::ErrorBody),
        (status = 413, description = "The body is over 2 MiB.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn validate_execution_inputs(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: axum::body::Bytes,
) -> EgretResult<Json<ValidateInputsDto>> {
    // The start's gate, its flow lookup and its refusals, in its order, so
    // this answers nothing a start would not (D14).
    require_flow(&st, &ctx, id, WF_MANAGE).await?;
    let row = startable_flow(&st, ctx.workspace_id.0, id).await?;
    let request = if body.is_empty() {
        StartExecutionRequest::default()
    } else {
        let value: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| Error::InvalidInput(format!("the body is not JSON: {e}")))?;
        if !value.is_object() {
            return Err(Error::InvalidInput("the body must be a JSON object".into()));
        }
        serde_json::from_value(value)
            .map_err(|e| Error::InvalidInput(format!("the body is not valid: {e}")))?
    };
    let posted = start_inputs(Some(Json(request)))?;
    let flow = parse(&row.source)
        .map_err(|e| Error::InvalidInput(format!("the flow does not parse: {}", e.message)))?;
    Ok(Json(inputs_answer(
        declared_inputs(&row.source),
        &flow,
        &flow.inputs,
        &posted,
    )))
}

/// The multipart start (W9a spec §7.1), in its order: the execution id is
/// generated first; each file part is streamed to `inputs/{input}/{file}` of
/// it ([`receive_parts`]); then ONE transaction inserts the row, checks the
/// FILE inputs, indexes the uploads and runs the first settle
/// (`start_execution_in`). Any failure after an upload began deletes the
/// execution's prefix, best effort: a start that never committed has no
/// execution for the pruner to find. (A client that disconnects drops this
/// future: the in-flight upload is aborted by `put_stream`'s guard and any
/// finished one is left for the orphan sweep.)
#[allow(clippy::result_large_err)]
async fn start_multipart(
    st: &WorkflowState,
    workspace: Uuid,
    started_by: Uuid,
    flow: &crate::repo::FlowRow,
    req: axum::extract::Request,
) -> std::result::Result<Uuid, axum::response::Response> {
    let parsed = parse(&flow.source).map_err(|e| {
        core_refusal(Error::InvalidInput(format!(
            "the flow does not parse: {}",
            e.message
        )))
    })?;
    let execution = Uuid::new_v4();
    let sink = PartSink::Start { execution };
    let Uploaded { inputs, files } =
        receive_parts(workspace, &parsed, &parsed.inputs, "the flow", &sink, req).await?;
    // W9c Task 9: in `worker::txn::transaction!`, so a first settle that
    // needs a read is rolled back, the read fetched, and the start run again
    // -- with the same id and the same uploads: they happened above, before
    // any transaction, and are not repeated.
    let started = crate::worker::txn::transaction!(&st.db.pool, |at| {
        crate::worker::start_execution_in_with(
            at,
            crate::worker::NewExecution {
                workspace_id: workspace,
                flow_id: Some(flow.id),
                source: &flow.source,
                inputs: serde_json::Value::Object(inputs.clone()),
                trigger: None,
                scheduled_date: None,
                trigger_execution_id: None,
                execution_depth: 0,
                flow_trigger_event_id: None,
                born_failed: false,
                replayed_from_execution_id: None,
                id: Some(execution),
                input_files: files.clone(),
                labels: None,
                backfill_id: None,
                variables: None,
                started_by: Some(started_by),
            },
        )
        .await
    })
    .map_err(core_refusal);
    if started.is_err() && !files.is_empty() {
        discard_sink(workspace, &parsed, &sink).await;
    }
    started
}

/// What a multipart body gave: each part's value by input id (a file part's
/// is its `kestra://` URI) and the files it stored.
struct Uploaded {
    inputs: serde_json::Map<String, serde_json::Value>,
    files: Vec<crate::storage::StoredFile>,
}

/// Where a multipart part's file goes (package 7c generalised W9a's start).
enum PartSink<'a> {
    /// A start or a replay: `inputs/{input}/{file}` of the new `execution`.
    Start { execution: Uuid },
    /// A resume (D6, S2): under the waiting `Pause` run's own task prefix,
    /// in a folder of this `request`'s, so a refused resume deletes only its
    /// own files and never the execution's.
    Resume {
        execution: Uuid,
        task_id: &'a str,
        task_run: Uuid,
        request: Uuid,
    },
    /// A validate (D8): the file is read and dropped; its value is its name.
    Discard,
}

/// The prefix everything `sink` stores lies under; `None` for
/// [`PartSink::Discard`], which stores nothing.
fn sink_prefix(
    fs: &crate::storage::FileStore,
    workspace: Uuid,
    parsed: &crate::models::Flow,
    sink: &PartSink<'_>,
) -> Option<String> {
    match sink {
        PartSink::Start { execution } => {
            Some(fs.execution_prefix(workspace, &parsed.namespace, &parsed.id, *execution))
        }
        PartSink::Resume {
            execution,
            task_id,
            task_run,
            request,
        } => Some(fs.resume_prefix(
            workspace,
            &parsed.namespace,
            &parsed.id,
            *execution,
            task_id,
            *task_run,
            *request,
        )),
        PartSink::Discard => None,
    }
}

/// A multipart body, its size capped at `limit` and its part headers at
/// [`MAX_MULTIPART_HEADER_BYTES`] (W9a fix round 1, I1).
#[allow(clippy::result_large_err)]
async fn open_multipart(
    req: axum::extract::Request,
    limit: usize,
) -> std::result::Result<(axum::extract::Multipart, Arc<MultipartGate>), axum::response::Response> {
    use axum::extract::FromRequest as _;
    let gate = Arc::new(MultipartGate::default());
    let req = req.map(|b| {
        let limited = axum::body::Body::new(http_body_util::Limited::new(b, limit));
        axum::body::Body::from_stream(HeaderBudget {
            inner: Box::pin(limited.into_data_stream()),
            pending: axum::body::Bytes::new(),
            gate: gate.clone(),
            yielded: false,
        })
    });
    let multipart = axum::extract::Multipart::from_request(req, &())
        .await
        .map_err(axum::response::IntoResponse::into_response)?;
    Ok((multipart, gate))
}

/// Read a multipart body against `declared` (each part named by one of its
/// ids; `owner` names who declares them in the refusal of any other part),
/// storing each file part where `sink` says (W9a spec §7.1; shared by the
/// start, the replay, package 7b, and the resume and its validate, package
/// 7c). `parsed` gives the namespace and the flow id of the storage paths.
/// On its own failure it deletes what it stored; once it has answered, the
/// caller deletes them ([`discard_sink`]) if what they were for did not
/// happen.
#[allow(clippy::result_large_err)]
async fn receive_parts(
    workspace: Uuid,
    parsed: &crate::models::Flow,
    declared: &[crate::models::Input],
    owner: &str,
    sink: &PartSink<'_>,
    req: axum::extract::Request,
) -> std::result::Result<Uploaded, axum::response::Response> {
    let fs = match (crate::storage::current(), sink) {
        (Some(fs), _) => Some(fs),
        // A validate stores nothing, so it needs no storage.
        (None, PartSink::Discard) => None,
        (None, _) => {
            return Err(core_refusal(Error::InvalidInput(
                "an uploaded FILE input needs internal storage, and egret has none configured \
                 (the `[storage]` section of its configuration)"
                    .into(),
            )))
        }
    };
    let limit = multipart_body_limit(fs.as_ref().map(|f| f.caps).unwrap_or_default());
    let (mut multipart, gate) = open_multipart(req, limit).await?;
    let mut uploading = false;
    let read = read_parts(
        fs.as_deref(),
        workspace,
        parsed,
        PartsOf {
            declared,
            owner,
            sink,
        },
        &mut multipart,
        &gate,
        limit,
        &mut uploading,
    )
    .await;
    if read.is_err() && uploading {
        discard_sink(workspace, parsed, sink).await;
    }
    read
}

/// The name of a multipart body's first part, or `None` for a body with no
/// part. Package 7c D5: a resume that takes no inputs refuses any part
/// before anything is stored.
#[allow(clippy::result_large_err)]
async fn multipart_first_part(
    req: axum::extract::Request,
) -> std::result::Result<Option<String>, axum::response::Response> {
    let limit = MAX_JSON_START_BODY_BYTES;
    let (mut multipart, gate) = open_multipart(req, limit).await?;
    gate.start_headers();
    let next = multipart.next_field().await;
    gate.end_headers();
    let field = next.map_err(|e| multipart_refusal(&gate, limit, e.status(), e.body_text()))?;
    Ok(field.map(|f| f.name().unwrap_or_default().to_string()))
}

/// Delete what [`receive_parts`] stored for `sink`, best effort: what it was
/// stored for never happened, so no row points at it.
async fn discard_sink(workspace: Uuid, parsed: &crate::models::Flow, sink: &PartSink<'_>) {
    let Some(fs) = crate::storage::current() else {
        return;
    };
    if let Some(prefix) = sink_prefix(&fs, workspace, parsed, sink) {
        discard_prefix(prefix).await;
    }
}

/// Delete everything under `prefix`, best effort, with a warning on failure.
async fn discard_prefix(prefix: String) {
    let Some(fs) = crate::storage::current() else {
        return;
    };
    if let Err(e) = fs.store.delete_prefix(&prefix).await {
        tracing::warn!(
            prefix = %prefix,
            error = %e,
            "a refused request's uploaded files could not be deleted; the orphan sweep will"
        );
    }
}

/// What [`read_parts`] reads a body against.
struct PartsOf<'a> {
    declared: &'a [crate::models::Input],
    owner: &'a str,
    sink: &'a PartSink<'a>,
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
async fn read_parts(
    fs: Option<&crate::storage::FileStore>,
    workspace: Uuid,
    parsed: &crate::models::Flow,
    of: PartsOf<'_>,
    multipart: &mut axum::extract::Multipart,
    gate: &MultipartGate,
    limit: usize,
    uploading: &mut bool,
) -> std::result::Result<Uploaded, axum::response::Response> {
    use futures_util::StreamExt as _;
    let bad = |m: String| core_refusal(Error::InvalidInput(m));
    let mut inputs = serde_json::Map::new();
    let mut files = Vec::new();
    loop {
        // The header budget is spent only here, while multer looks for the
        // next part's headers (I1); a part's data is bounded by its own caps.
        gate.start_headers();
        let next = multipart.next_field().await;
        gate.end_headers();
        let Some(field) =
            next.map_err(|e| multipart_refusal(gate, limit, e.status(), e.body_text()))?
        else {
            break;
        };
        let Some(name) = field.name().map(str::to_string) else {
            return Err(bad(
                "a multipart part has no name: each part is named by the input it is for".into(),
            ));
        };
        let Some(input) = of.declared.iter().find(|i| i.id == name) else {
            return Err(bad(format!(
                "{} declares no input `{name}`: each multipart part is named by an input id",
                of.owner
            )));
        };
        if inputs.contains_key(&name) {
            return Err(bad(format!(
                "input `{name}` is given by more than one part"
            )));
        }
        let value = match field.file_name().map(str::to_string) {
            // D8: a validate reads the file and drops it; the would-be value
            // is its name, not a URI.
            Some(file_name) if matches!(of.sink, PartSink::Discard) => {
                // The upload's own checks (a FILE input, a name, an allowed
                // extension), so a validate refuses what a resume would.
                crate::storage::inputs::admit(input, &file_name)
                    .map_err(|e| upload_refusal(e, gate, limit))?;
                let mut field = field;
                while field
                    .chunk()
                    .await
                    .map_err(|e| multipart_refusal(gate, limit, e.status(), e.body_text()))?
                    .is_some()
                {}
                file_name
            }
            Some(file_name) => {
                let Some(fs) = fs else {
                    return Err(core_refusal(Error::Internal(anyhow::anyhow!(
                        "a multipart sink that stores files, without internal storage"
                    ))));
                };
                *uploading = true;
                let mut body = tokio_util::io::StreamReader::new(
                    field.map(|chunk| chunk.map_err(std::io::Error::other)),
                );
                let stored = match of.sink {
                    PartSink::Start { execution } => {
                        crate::storage::inputs::upload_input(
                            fs,
                            workspace,
                            &parsed.namespace,
                            &parsed.id,
                            *execution,
                            input,
                            &file_name,
                            &mut body,
                        )
                        .await
                    }
                    PartSink::Resume {
                        execution,
                        task_id,
                        task_run,
                        request,
                    } => {
                        crate::storage::inputs::upload_resume_input(
                            fs,
                            workspace,
                            &parsed.namespace,
                            &parsed.id,
                            *execution,
                            task_id,
                            *task_run,
                            *request,
                            input,
                            &file_name,
                            &mut body,
                        )
                        .await
                    }
                    PartSink::Discard => unreachable!("a Discard part is drained above"),
                }
                .map_err(|e| upload_refusal(e, gate, limit))?;
                let uri = stored.uri.clone();
                files.push(stored);
                uri
            }
            None => read_text_part(field, &name, gate, limit).await?,
        };
        inputs.insert(name, serde_json::Value::String(value));
    }
    Ok(Uploaded { inputs, files })
}

/// A text part, whole, at most [`MAX_TEXT_PART_BYTES`], as UTF-8.
#[allow(clippy::result_large_err)]
async fn read_text_part(
    mut field: axum::extract::multipart::Field<'_>,
    name: &str,
    gate: &MultipartGate,
    limit: usize,
) -> std::result::Result<String, axum::response::Response> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|e| multipart_refusal(gate, limit, e.status(), e.body_text()))?
    {
        if bytes.len() + chunk.len() > MAX_TEXT_PART_BYTES {
            return Err(refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "Invalid value for input `{name}`: a text part is at most \
                     {MAX_TEXT_PART_BYTES} bytes; upload a file for a FILE input"
                ),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| {
        core_refusal(Error::InvalidInput(format!(
            "Invalid value for input `{name}`: a text part must be UTF-8"
        )))
    })
}

/// [`crate::storage::inputs::UploadError`] as the response: the caller's
/// errors are 4xx naming the input, a store failure is a 503 (spec §11: not
/// the caller's fault, and retryable). A body cut off by the route's own
/// limit is the BODY's refusal, naming that limit (M1).
fn upload_refusal(
    e: crate::storage::inputs::UploadError,
    gate: &MultipartGate,
    limit: usize,
) -> axum::response::Response {
    use crate::storage::inputs::UploadError;
    match e {
        UploadError::Author(m) => core_refusal(Error::InvalidInput(m)),
        UploadError::TooLarge(m) => refuse(StatusCode::PAYLOAD_TOO_LARGE, m),
        UploadError::Body { message, source } => {
            let status = source
                .get_ref()
                .and_then(|e| e.downcast_ref::<axum::extract::multipart::MultipartError>())
                .map(|m| m.status())
                .unwrap_or(StatusCode::BAD_REQUEST);
            multipart_refusal(gate, limit, status, message)
        }
        UploadError::Store(m) => {
            tracing::warn!(error = %m, "a FILE input upload failed in internal storage");
            refuse(StatusCode::SERVICE_UNAVAILABLE, m)
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/pause",
    summary = "Pause execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    responses(
        (status = 200, description = "The execution is `PAUSED`. Runs already running finish and record their results; no run is created or started until it is resumed. The body is its detail afterwards, with `paused_by_hand: true`.", body = ExecutionDto),
        (status = 400, description = "The execution is a loop iteration: pause its loop root instead (the message names it). Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed; or its flow is in the trash, or no longer exists at all.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_running`: the execution is not `RUNNING` or `RESTARTED` (`KILLING`, `PAUSED` and every terminal state included; the message names the state), or a `Pause` or `LoopUntil` task is already waiting (resume that task instead). Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Pause a running execution by hand (package 7c D3; Kestra
/// `ExecutionService.pause`, `ES:907-916`).
///
/// One `SetExecutionState { PAUSED }` under the execution's lock
/// ([`worker::pause_by_hand`](crate::worker::pause_by_hand)), which re-checks
/// the state and the runs there. A disabled flow does not block it (D9).
async fn pause_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> std::result::Result<Json<ExecutionDto>, ExecOpError> {
    let ws = ctx.workspace_id.0;
    let before = pause_gate(&st, &ctx, id).await?;
    pause_write(&st, &ctx, id, &before.execution.state).await?;
    let detail = st.executions.get(ws, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

/// What a pause needs before it reads any state: the caller may manage the
/// execution, it is in this workspace (the scoped read keeps a foreign id
/// from ever reaching the unscoped worker), it is not a loop iteration, and
/// its flow is live. Shared by the single route and the bulk pre-flight.
async fn pause_gate(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<crate::repo::ExecutionDetail, ExecOpError> {
    require_exec(st, ctx, id, WF_MANAGE).await?;
    let ws = ctx.workspace_id.0;
    let before = st.executions.get(ws, id).await?;
    if let (Some(root), Some(_)) = (
        before.execution.parent_execution_id,
        before.execution.loop_index,
    ) {
        return Err(ExecOpError::loop_iteration(id, root, "cannot be paused"));
    }
    live_flow_of(st, ws, &before).await?;
    Ok(before)
}

/// The pause and its audit, with the single route's coded refusals.
async fn pause_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    from_state: &str,
) -> std::result::Result<(), ExecOpError> {
    let ws = ctx.workspace_id.0;
    match crate::worker::pause_by_hand(&st.db.pool, ws, id).await? {
        crate::worker::Paused::Done => {}
        crate::worker::Paused::NotRunning(state) => {
            return Err(ExecOpError::conflict(
                NOT_RUNNING_CODE,
                format!(
                    "execution {id} is {state}; only a RUNNING or RESTARTED execution can be \
                     paused"
                ),
            ));
        }
        // Spec Q5: a waiting task would make this pause not "by hand" (D1).
        crate::worker::Paused::TaskWaiting => {
            return Err(ExecOpError::conflict(
                NOT_RUNNING_CODE,
                format!(
                    "execution {id} has a Pause or LoopUntil task already waiting, so it cannot \
                     be paused by hand; resume that task instead"
                ),
            ));
        }
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:pause",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({ "from_state": from_state }),
    ));
    Ok(())
}

/// Bulk pre-flight of a pause for one id: read-only. The single route's gate
/// ([`pause_gate`]), then the executor's own refusal rule
/// ([`executor::pause_refusal_of`](crate::executor::pause_refusal_of), the
/// one `pause_by_hand` applies under the lock). Fixed, safe reasons.
async fn pause_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<(), bulk::Invalid> {
    let before = pause_gate(st, ctx, id)
        .await
        .map_err(|e| invalid_id(id, gate_reason(&e)))?;
    use crate::executor::PauseRefusal as R;
    match crate::executor::pause_refusal_of(
        crate::worker::from_wire(&before.execution.state),
        before
            .runs
            .iter()
            .map(|r| crate::worker::from_wire(&r.state)),
    ) {
        None => Ok(()),
        Some(R::NotRunning(_)) => Err(invalid_id(id, "not running")),
        Some(R::TaskWaiting) => Err(invalid_id(id, "task waiting")),
    }
}

/// The pause and its audit for one execution, as a core error (what a bulk
/// apply reports). The caller has run [`pause_check`].
async fn pause_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> EgretResult<()> {
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    pause_write(st, ctx, id, &before.execution.state)
        .await
        .map_err(op_error_to_core)
}

async fn pause_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    Ok(bulk::bulk_apply(
        ids,
        |id| pause_check(st, ctx, id),
        |id| pause_apply(st, ctx, id),
    )
    .await?)
}

/// `POST …/executions/pause/by-ids`' body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkIds {
    /// At most 1000 execution ids.
    pub ids: Vec<Uuid>,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/pause/by-ids",
    summary = "Pause executions by IDs",
    tag = "workflow",
    params(WorkspacePath),
    request_body = BulkIds,
    responses(
        (status = 200, description = "Every listed execution is `PAUSED`.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was paused: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, not yours to manage, a loop iteration, not `RUNNING`/`RESTARTED`, or already has a `Pause`/`LoopUntil` waiting.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Pause several running executions by hand, all or none (package 7f).
async fn pause_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<BulkIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    pause_bulk(&st, &ctx, body.ids).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/pause/by-query",
    summary = "Pause executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery),
    responses(
        (status = 200, description = "Every matched execution is `PAUSED`.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was paused: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Pause every execution a filter matches, all or none (package 7f).
async fn pause_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    pause_bulk(&st, &ctx, ids).await
}

/// `?state=` of the unqueue routes (and of the by-ids body's batch).
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct UnqueueStateQuery {
    /// The terminal state the queued execution(s) move to, as an execution
    /// state wire value (`CANCELLED`, `FAILED`, `KILLED`, `SUCCESS`, ...).
    /// Default `CANCELLED`. A non-terminal state is 400
    /// `unqueue_state_not_terminal`.
    pub state: Option<String>,
}

/// `target_state` of `unqueue/by-query`: the by-query filter already owns
/// `state` (the states to match), so the target is spelled apart.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct UnqueueTargetQuery {
    /// As [`UnqueueStateQuery::state`]. Default `CANCELLED`.
    pub target_state: Option<String>,
}

/// The unqueue target: `CANCELLED` when absent, otherwise a known TERMINAL
/// state (package 8b).
fn unqueue_target(raw: Option<&str>) -> std::result::Result<RunState, ExecOpError> {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return Ok(RunState::Cancelled);
    };
    let state = crate::worker::from_wire(&raw.to_ascii_uppercase()).ok_or_else(|| {
        ExecOpError::Coded(
            StatusCode::BAD_REQUEST,
            UNQUEUE_STATE_NOT_TERMINAL_CODE,
            format!(
                "`{raw}` is not an execution state; an unqueued execution must end in a terminal one"
            ),
        )
    })?;
    if !state.is_terminal() {
        return Err(ExecOpError::Coded(
            StatusCode::BAD_REQUEST,
            UNQUEUE_STATE_NOT_TERMINAL_CODE,
            format!(
                "`{}` is not a terminal state; an unqueued execution must end in one",
                state.wire()
            ),
        ));
    }
    Ok(state)
}

/// Read-only: may the manager unqueue `id`? Exists in this workspace, the
/// caller may manage it, and it is `QUEUED`. `Ok(Some(state))` is the
/// worker's refusal rule ([`crate::worker::unqueue_refusal`], the one
/// `unqueue` applies under the lock). The single route and the bulk
/// pre-flight share it.
async fn unqueue_would_refuse(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<Option<String>, ExecOpError> {
    require_exec(st, ctx, id, WF_MANAGE).await?;
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(crate::worker::unqueue_refusal(crate::worker::from_wire(
        &before.execution.state,
    )))
}

fn not_queued_error(id: Uuid, state: &str) -> ExecOpError {
    not_queued_for(id, state, "unqueued")
}

fn not_queued_for(id: Uuid, state: &str, verb: &str) -> ExecOpError {
    ExecOpError::conflict(
        NOT_QUEUED_CODE,
        format!("execution {id} is {state}; only a QUEUED execution can be {verb}"),
    )
}

/// The unqueue and its audit, with the single route's coded refusal.
async fn unqueue_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    target: RunState,
) -> std::result::Result<(), ExecOpError> {
    let ws = ctx.workspace_id.0;
    match crate::worker::unqueue(&st.db.pool, ws, id, target).await? {
        crate::worker::Unqueued::Done => {}
        crate::worker::Unqueued::NotQueued(state) => return Err(not_queued_error(id, &state)),
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:unqueue",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({ "to_state": target.wire() }),
    ));
    Ok(())
}

async fn unqueue_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<(), bulk::Invalid> {
    match unqueue_would_refuse(st, ctx, id).await {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(invalid_id(id, "not queued")),
        Err(e) => Err(invalid_id(id, gate_reason(&e))),
    }
}

async fn unqueue_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    target: RunState,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    Ok(bulk::bulk_apply(
        ids,
        |id| unqueue_check(st, ctx, id),
        |id| async move {
            unqueue_write(st, ctx, id, target)
                .await
                .map_err(op_error_to_core)
        },
    )
    .await?)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/unqueue",
    summary = "Unqueue execution",
    operation_id = "unqueue_execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        UnqueueStateQuery,
    ),
    responses(
        (status = 200, description = "The execution left the queue for the target terminal state (`CANCELLED` unless `?state=` says otherwise). It never runs. The body is its detail afterwards.", body = ExecutionDto),
        (status = 400, description = "`unqueue_state_not_terminal`: `?state=` is not a terminal state (or not an execution state at all). Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace.", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_queued`: the execution is not `QUEUED` (the message names the state). Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Take a `QUEUED` execution out of its flow's queue by moving it to a
/// terminal state (package 8b).
async fn unqueue_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<UnqueueStateQuery>,
) -> std::result::Result<Json<ExecutionDto>, ExecOpError> {
    let target = unqueue_target(q.state.as_deref())?;
    if let Some(state) = unqueue_would_refuse(&st, &ctx, id).await? {
        return Err(not_queued_error(id, &state));
    }
    unqueue_write(&st, &ctx, id, target).await?;
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/unqueue/by-ids",
    summary = "Unqueue executions by IDs",
    operation_id = "unqueue_executions_by_ids",
    tag = "workflow",
    params(WorkspacePath, UnqueueStateQuery),
    request_body = BulkIds,
    responses(
        (status = 200, description = "Every listed execution left the queue for the target terminal state.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was unqueued: `unqueue_state_not_terminal`, `too_many` (more than 1000 ids), or an `invalids` list naming every id that is missing, not yours to manage, or not `QUEUED`.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Unqueue several `QUEUED` executions to one terminal state, all or none
/// (package 8b).
async fn unqueue_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<UnqueueStateQuery>,
    Json(body): Json<BulkIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    let target = unqueue_target(q.state.as_deref()).map_err(BulkRouteError::Exec)?;
    unqueue_bulk(&st, &ctx, body.ids, target).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/unqueue/by-query",
    summary = "Unqueue executions matching a filter",
    operation_id = "unqueue_executions_by_query",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery, UnqueueTargetQuery),
    responses(
        (status = 200, description = "Every matched execution left the queue for the target terminal state.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was unqueued: `unqueue_state_not_terminal`, `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Unqueue every execution a filter matches to one terminal state, all or
/// none (package 8b). The filter's `state` picks WHICH executions; the target
/// is `target_state`.
async fn unqueue_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Query(t): Query<UnqueueTargetQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let target = unqueue_target(t.target_state.as_deref()).map_err(BulkRouteError::Exec)?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    unqueue_bulk(&st, &ctx, ids, target).await
}

/// Read-only: may the manager force-run `id`? Exists in this workspace, the
/// caller may manage it, and it is `QUEUED` -- the worker's one rule
/// ([`crate::worker::force_run_refusal`]). The single route and the bulk
/// pre-flight share it.
async fn force_run_would_refuse(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<Option<String>, ExecOpError> {
    require_exec(st, ctx, id, WF_MANAGE).await?;
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(crate::worker::force_run_refusal(crate::worker::from_wire(
        &before.execution.state,
    )))
}

/// The force-run and its audit, with the single route's coded refusal.
async fn force_run_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<(), ExecOpError> {
    let ws = ctx.workspace_id.0;
    match crate::worker::force_run(&st.db.pool, ws, id).await? {
        crate::worker::ForceRun::Started => {}
        crate::worker::ForceRun::NotQueued(state) => {
            return Err(not_queued_for(id, &state, "force-run"))
        }
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:force_run",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({}),
    ));
    Ok(())
}

async fn force_run_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<(), bulk::Invalid> {
    match force_run_would_refuse(st, ctx, id).await {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(invalid_id(id, "not queued")),
        Err(e) => Err(invalid_id(id, gate_reason(&e))),
    }
}

async fn force_run_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    Ok(bulk::bulk_apply(
        ids,
        |id| force_run_check(st, ctx, id),
        |id| async move { force_run_write(st, ctx, id).await.map_err(op_error_to_core) },
    )
    .await?)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/force-run",
    summary = "Force run execution",
    operation_id = "force_run_execution",
    tag = "workflow",
    params(WorkspacePath, ("id" = Uuid, Path, description = "Execution id")),
    responses(
        (status = 200, description = "The queued execution started now, bypassing the flow's concurrency limit. The body is its detail afterwards.", body = ExecutionDto),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_queued`: the execution is not `QUEUED` (the message names the state). Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Start a `QUEUED` execution now, bypassing its flow's concurrency limit
/// (package 8b).
async fn force_run_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> std::result::Result<Json<ExecutionDto>, ExecOpError> {
    if let Some(state) = force_run_would_refuse(&st, &ctx, id).await? {
        return Err(not_queued_for(id, &state, "force-run"));
    }
    force_run_write(&st, &ctx, id).await?;
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/force-run/by-ids",
    summary = "Force run executions by IDs",
    operation_id = "force_run_executions_by_ids",
    tag = "workflow",
    params(WorkspacePath),
    request_body = BulkIds,
    responses(
        (status = 200, description = "Every listed execution started now, bypassing the flow's limit.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was started: `too_many` (more than 1000 ids), or an `invalids` list naming every id that is missing, not yours to manage, or not `QUEUED`.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Force-run several `QUEUED` executions, all or none (package 8b).
async fn force_run_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<BulkIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    force_run_bulk(&st, &ctx, body.ids).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/force-run/by-query",
    summary = "Force run executions matching a filter",
    operation_id = "force_run_executions_by_query",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery),
    responses(
        (status = 200, description = "Every matched execution started now, bypassing the flow's limit.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was started: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Force-run every execution a filter matches, all or none (package 8b).
async fn force_run_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    force_run_bulk(&st, &ctx, ids).await
}

/// What a resume finds waiting, read from the scoped detail before any body
/// is read (package 7c D5). The worker decides again under the lock and
/// answers `Moved` when the `Pause` run is no longer the one read here.
enum Waiting {
    /// `PAUSED` and no run waits (D1).
    ByHand,
    /// The first waiting `Pause` run in run order, and its `onResume`
    /// (empty when it declares none).
    Pause {
        run: Uuid,
        task_id: String,
        on_resume: Vec<crate::models::Input>,
    },
    /// Only a `LoopUntil` waits, which a resume does not end.
    LoopOnly,
}

fn waiting_of(detail: &crate::repo::ExecutionDetail) -> EgretResult<Waiting> {
    let by_hand = crate::executor::paused_by_hand_of(
        crate::worker::from_wire(&detail.execution.state),
        detail
            .runs
            .iter()
            .map(|r| crate::worker::from_wire(&r.state)),
    );
    if by_hand {
        return Ok(Waiting::ByHand);
    }
    // The engine's own spelling (`executor::Resume::wire`): a `Pause` waits
    // with `NEVER` or `TERMINAL:*`; a `LoopUntil` with `ITERATE`. `runs` is
    // in `run_ix` order, as `executor::first_waiting_pause` reads it.
    let Some(run) = detail.runs.iter().find(|r| {
        r.state == "PAUSED"
            && r.resume_with
                .as_deref()
                .is_some_and(|w| w == "NEVER" || w.starts_with("TERMINAL:"))
    }) else {
        return Ok(Waiting::LoopOnly);
    };
    let flow = parse(&detail.source).map_err(|e| {
        Error::Internal(anyhow::anyhow!(
            "execution {}: its frozen source does not parse: {}",
            detail.execution.id,
            e.message
        ))
    })?;
    let on_resume = crate::spec::path::find_task(&flow, &run.task_id)
        .and_then(|t| match &t.kind {
            crate::models::TaskKind::Pause(p) => p.on_resume.clone(),
            _ => None,
        })
        .unwrap_or_default();
    Ok(Waiting::Pause {
        run: run.id,
        task_id: run.task_id.clone(),
        on_resume,
    })
}

/// 400 `resume_inputs_unexpected` (D5).
fn resume_inputs_unexpected(id: Uuid) -> ExecOpError {
    ExecOpError::Coded(
        StatusCode::BAD_REQUEST,
        RESUME_INPUTS_UNEXPECTED_CODE,
        format!(
            "execution {id} takes no inputs to resume: it is paused by hand, the waiting Pause \
             declares no onResume, or no Pause waits"
        ),
    )
}

/// The worker's answer to a resume, as a coded refusal (D5). `no_body_for` is
/// the waiting `Pause`'s task id when the request carried no inputs at all,
/// so a refusal of a required `onResume` input says the body was missing.
fn resume_outcome(
    id: Uuid,
    outcome: EgretResult<crate::worker::Resumed>,
    no_body_for: Option<&str>,
) -> std::result::Result<crate::worker::Resumed, ExecOpError> {
    use crate::worker::{ResumeRefused, Resumed};
    Ok(match outcome? {
        r @ (Resumed::Released(_) | Resumed::ByHand) => r,
        Resumed::NotPaused => {
            return Err(ExecOpError::conflict(
                NOT_PAUSED_CODE,
                format!(
                    "execution {id} is no longer PAUSED; its pause ended before the resume \
                     reached it"
                ),
            ))
        }
        // An execution paused only by a waiting `LoopUntil` (W7b Task 3 fix
        // round 2): a 409, never a 200 that changed nothing.
        Resumed::NoPauseWaiting => {
            return Err(ExecOpError::Core(Error::Conflict(
                "Nothing to resume: no Pause task is waiting. The execution is waiting on a loop \
                 condition, which ends on its own schedule."
                    .to_string(),
            )))
        }
        Resumed::Refused(ResumeRefused::InputsUnexpected) => {
            return Err(resume_inputs_unexpected(id))
        }
        Resumed::Refused(ResumeRefused::Invalid(m)) => {
            return Err(ExecOpError::Core(Error::InvalidInput(match no_body_for {
                Some(task) => format!(
                    "{m}: the Pause `{task}` waits for onResume inputs, and the resume sent none; \
                     send them in its body"
                ),
                None => m,
            })))
        }
        Resumed::Refused(ResumeRefused::Moved) => {
            return Err(ExecOpError::Core(Error::Conflict(format!(
                "what execution {id} waits on changed between this request's read and its lock \
                 (another resume, a pause by hand, or a Pause that started waiting); reload it \
                 and resume again"
            ))))
        }
    })
}

/// [`resume_outcome`] as the response.
#[allow(clippy::result_large_err)]
fn resume_answer(
    id: Uuid,
    outcome: EgretResult<crate::worker::Resumed>,
    no_body_for: Option<&str>,
) -> std::result::Result<crate::worker::Resumed, axum::response::Response> {
    use axum::response::IntoResponse as _;
    resume_outcome(id, outcome, no_body_for).map_err(|e| e.into_response())
}

/// What a resume reads before it looks at a body: the caller may manage the
/// execution, it is in this workspace, its flow is live, it is `PAUSED`, and
/// what it waits on. Shared by the single route and the bulk pre-flight.
async fn resume_read(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
) -> std::result::Result<(crate::repo::ExecutionDetail, Waiting), ExecOpError> {
    require_exec(st, ctx, id, WF_MANAGE).await?;
    let ws = ctx.workspace_id.0;
    let before = st.executions.get(ws, id).await?;
    live_flow_of(st, ws, &before).await?;
    if crate::worker::from_wire(&before.execution.state) != Some(RunState::Paused) {
        return Err(ExecOpError::not_paused(id, &before.execution.state));
    }
    let waiting = waiting_of(&before)?;
    Ok((before, waiting))
}

/// The resume's audit record (never the input values: a SECRET may be among
/// them).
fn resume_audit(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    from_state: &str,
    resumed: &crate::worker::Resumed,
    expected: Option<Uuid>,
    inputs_given: bool,
) {
    let by_hand = matches!(resumed, crate::worker::Resumed::ByHand);
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_execution:resume",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({
            "from_state": from_state,
            "by_hand": by_hand,
            "task_run_id": if by_hand { None } else { expected },
            "inputs_given": inputs_given,
        }),
    ));
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/resume",
    summary = "Resume execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    request_body(
        description = "Optional. No body, `{}`, or `\"inputs\": null` resumes with no inputs. With `inputs` (JSON, `StartExecutionRequest`, at most 2 MiB; no `Content-Type` is read as JSON) or `multipart/form-data` (`StartExecutionMultipart`; one part per input id, a file part stored under the Pause run, at most `workflow.storage.max_file_bytes` + 1 MiB), the values are checked against the first waiting Pause's `onResume` as a start checks the flow's `inputs:`, and written to its outputs as `onResume`. **A Pause whose `onResume` has a required input with no default needs a body**: without one the resume is refused (400) naming that input.",
        content(
            (StartExecutionRequest = "application/json"),
            (StartExecutionMultipart = "multipart/form-data"),
        ),
    ),
    responses(
        (status = 200, description = "Paused by hand: the execution is `RUNNING` again and runs on. A `Pause` waiting: the first one in run order ends `SUCCESS` with `outputs.onResume` (the checked values; a SECRET value is `******`, a FILE value the URI of the file stored under the Pause run) and `outputs.resumed` (`by`, `on`, `to`), whatever its `pauseDuration:` or `timeout:`; every other waiting `Pause` ends `SUCCESS` with `onResume: {}`; the execution then runs on. The body is its detail afterwards.", body = ExecutionDto),
        (status = 400, description = "`resume_inputs_unexpected`: inputs (or any multipart part) were sent, and the execution is paused by hand, the waiting Pause declares no `onResume`, or no Pause waits (only a `LoopUntil`). No code: `inputs` is not a JSON object; an input is refused by the start check, or names no `onResume` input of the Pause (the message names it) -- including a required input with no default when no body was sent; the flow runs `egret.sql`, the waiting Pause declares `onResume`, and the caller is not the flow's creator; a SECRET input was given and this deployment has no `secrets.master_key`; or a multipart part is refused (it names no `onResume` input, names one twice, carries a file for a non-`FILE` input, or a file whose extension is not allowed). Nothing is written, and a file the request uploaded is deleted.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed; or its flow is in the trash, or no longer exists at all. A disabled flow is not refused.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_paused`: the execution is not PAUSED, or its pause ended before the resume took the execution's lock. No code: it is PAUSED only because a `LoopUntil` waits for its next iteration and no `Pause` task is waiting; or what waits changed between the request's read and the execution's lock (another request resumed the Pause first, the execution was paused by hand since, or a Pause started waiting that declares `onResume` or while inputs were sent to an execution read as having none): reload it and resume again. A resume that changes nothing must not answer 200.", body = egret_core::http::ErrorBody),
        (status = 413, description = "An uploaded file is over `workflow.storage.max_file_bytes`, a text part is over 1 MiB, or the JSON body is over 2 MiB. Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 415, description = "A `Content-Type` that is neither `application/json` nor `multipart/form-data`.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
        (status = 503, description = "Internal storage failed while an uploaded file was being stored. Nothing is written; the request can be retried.", body = egret_core::http::ErrorBody),
    ),
)]
/// Resume a `PAUSED` execution by hand, with `onResume` inputs when the
/// waiting `Pause` declares them (package 7c D5-D7, D9; Kestra
/// `ExecutionService.resume`, `ES:880-897`).
///
/// The `PAUSED` check is made twice: here off the scoped read (so a foreign
/// id never reaches the unscoped worker, and the common refusal is cheap),
/// and again by [`worker::resume_with`](crate::worker::resume_with) under the
/// execution's lock, which decides the race with the waker and with another
/// resume. The `egret.sql` gate (D7) and the trash gate (D9) come before the
/// body is read, so a refused resume stores nothing; once files are stored
/// under the `Pause` run (S2), every answer but a success deletes them.
#[allow(clippy::result_large_err)]
async fn resume_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    req: axum::extract::Request,
) -> std::result::Result<Json<ExecutionDto>, axum::response::Response> {
    use axum::response::IntoResponse as _;
    let op = |e: ExecOpError| e.into_response();
    let ws = ctx.workspace_id.0;
    let (before, waiting) = resume_read(&st, &ctx, id).await.map_err(op)?;
    let (expected, task_id, on_resume) = match &waiting {
        Waiting::Pause {
            run,
            task_id,
            on_resume,
        } => (Some(*run), Some(task_id.as_str()), on_resume.as_slice()),
        Waiting::ByHand | Waiting::LoopOnly => (None, None, &[][..]),
    };
    // D7, before any body is read: inputs a creator's SQL can read are the
    // creator's to give. Judged on the frozen source, which is what runs.
    let parsed = if on_resume.is_empty() {
        None
    } else {
        let flow = parse(&before.source).map_err(|e| {
            core_refusal(Error::Internal(anyhow::anyhow!(
                "execution {id}: its frozen source does not parse: {}",
                e.message
            )))
        })?;
        let mut conn = st
            .db
            .pool
            .acquire()
            .await
            .map_err(|e| core_refusal(Error::Internal(anyhow::Error::new(e))))?;
        crate::worker::sql_principal::check_resume_inputs(
            &mut conn,
            &flow,
            before.execution.flow_id,
            ctx.principal.user_id.0,
        )
        .await
        .map_err(core_refusal)?;
        Some(flow)
    };

    // The body (D5, D6).
    let request = Uuid::new_v4();
    let (inputs, files, uploaded) = if is_multipart(req.headers()) {
        match (&parsed, expected, task_id) {
            (Some(flow), Some(run), Some(task_id)) => {
                let sink = PartSink::Resume {
                    execution: id,
                    task_id,
                    task_run: run,
                    request,
                };
                let Uploaded { inputs, files } = receive_parts(
                    ws,
                    flow,
                    on_resume,
                    &format!("the Pause `{task_id}`"),
                    &sink,
                    req,
                )
                .await?;
                let uploaded = if files.is_empty() {
                    None
                } else {
                    crate::storage::current().and_then(|fs| sink_prefix(&fs, ws, flow, &sink))
                };
                (Some(inputs), files, uploaded)
            }
            // No `onResume` applies: any part is refused before anything is
            // stored (T4 review, item 2).
            _ => match multipart_first_part(req).await? {
                Some(_) => return Err(op(resume_inputs_unexpected(id))),
                None => (None, Vec::new(), None),
            },
        }
    } else {
        let inputs = match read_json_body(&st, req).await?.and_then(|b| b.inputs) {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => match start_inputs(Some(Json(StartExecutionRequest { inputs: Some(v) })))
                .map_err(core_refusal)?
            {
                serde_json::Value::Object(m) => Some(m),
                // `start_inputs` answers an object or refuses.
                _ => None,
            },
        };
        // No `onResume` applies (paused by hand, a `Pause` without one, or
        // only a `LoopUntil`): inputs are refused here, before the worker,
        // as a multipart part is (T5 review C1). The worker refuses them
        // again under the lock.
        if on_resume.is_empty() && inputs.as_ref().is_some_and(|m| !m.is_empty()) {
            return Err(op(resume_inputs_unexpected(id)));
        }
        (inputs, Vec::new(), None)
    };

    let outcome = crate::worker::resume_with(
        &st.db.pool,
        &crate::worker::ResumeRequest {
            id,
            inputs: inputs.as_ref(),
            files: &files,
            expected,
        },
    )
    .await;
    let answered = resume_answer(id, outcome, task_id.filter(|_| inputs.is_none()));
    // Nothing was resumed: what this request stored goes too (T4 review,
    // item 1) -- its own prefix only, never the execution's.
    if answered.is_err() {
        if let Some(prefix) = uploaded {
            discard_prefix(prefix).await;
        }
    }
    let resumed = answered?;
    resume_audit(
        &st,
        &ctx,
        id,
        &before.execution.state,
        &resumed,
        expected,
        inputs.as_ref().is_some_and(|m| !m.is_empty()),
    );
    let detail = st.executions.get(ws, id).await.map_err(core_refusal)?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

/// What a bulk resume gives every execution: the `inputs` as the single
/// route's JSON body reads them (`None` = no inputs).
fn bulk_resume_inputs(
    inputs: Option<serde_json::Value>,
) -> EgretResult<Option<serde_json::Map<String, serde_json::Value>>> {
    Ok(
        match start_inputs(Some(Json(StartExecutionRequest { inputs })))? {
            serde_json::Value::Object(m) if !m.is_empty() => Some(m),
            _ => None,
        },
    )
}

/// Bulk pre-flight of a resume for one id: read-only. The single route's
/// reads ([`resume_read`]: manage, exists, live flow, `PAUSED`), a Pause (or
/// a hand pause) that a resume ends, and the SAME inputs judged against that
/// execution's own waiting `Pause` by the worker's own rule
/// ([`worker::resume_values`](crate::worker::resume_values), plus the D7
/// `egret.sql` gate), so a pass here cannot be refused there for a bad
/// input. A FILE input cannot be sent in a JSON bulk body. Fixed, safe reasons.
async fn resume_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    inputs: Option<&serde_json::Map<String, serde_json::Value>>,
) -> std::result::Result<(), bulk::Invalid> {
    let (before, waiting) = resume_read(st, ctx, id)
        .await
        .map_err(|e| invalid_id(id, gate_reason(&e)))?;
    let (task_id, on_resume) = match &waiting {
        Waiting::LoopOnly => return Err(invalid_id(id, "nothing to resume")),
        Waiting::ByHand => (None, &[][..]),
        Waiting::Pause {
            task_id, on_resume, ..
        } => (Some(task_id.as_str()), on_resume.as_slice()),
    };
    let posted = inputs.cloned().unwrap_or_default();
    if on_resume.is_empty() {
        return if posted.is_empty() {
            Ok(())
        } else {
            Err(invalid_id(id, "inputs not accepted"))
        };
    }
    let task_id = task_id.unwrap_or_default();
    let flow = parse(&before.source).map_err(|_| invalid_id(id, "could not be checked"))?;
    if on_resume.iter().any(|i| {
        i.r#type == crate::models::InputType::File
            && posted.get(&i.id).is_some_and(|v| !v.is_null())
    }) {
        return Err(invalid_id(id, "invalid inputs"));
    }
    crate::worker::resume_values(&flow, task_id, on_resume, &posted)
        .map_err(|_| invalid_id(id, "invalid inputs"))?;
    let mut conn = st
        .db
        .pool
        .acquire()
        .await
        .map_err(|_| invalid_id(id, "could not be checked"))?;
    crate::worker::sql_principal::check_resume_inputs(
        &mut conn,
        &flow,
        before.execution.flow_id,
        ctx.principal.user_id.0,
    )
    .await
    .map_err(|_| invalid_id(id, "not permitted"))?;
    Ok(())
}

/// The resume and its audit for one execution, as a core error (what a bulk
/// apply reports). The caller has run [`resume_check`]; the worker decides
/// again under the lock.
async fn resume_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    inputs: Option<&serde_json::Map<String, serde_json::Value>>,
) -> EgretResult<()> {
    let (before, waiting) = resume_read(st, ctx, id).await.map_err(op_error_to_core)?;
    let expected = match &waiting {
        Waiting::Pause { run, .. } => Some(*run),
        Waiting::ByHand | Waiting::LoopOnly => None,
    };
    let outcome = crate::worker::resume_with(
        &st.db.pool,
        &crate::worker::ResumeRequest {
            id,
            inputs,
            files: &[],
            expected,
        },
    )
    .await;
    let resumed = resume_outcome(id, outcome, None).map_err(op_error_to_core)?;
    resume_audit(
        st,
        ctx,
        id,
        &before.execution.state,
        &resumed,
        expected,
        inputs.is_some_and(|m| !m.is_empty()),
    );
    Ok(())
}

async fn resume_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    inputs: Option<serde_json::Value>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    let inputs = bulk_resume_inputs(inputs)?;
    Ok(bulk::bulk_apply(
        ids,
        |id| resume_check(st, ctx, id, inputs.as_ref()),
        |id| resume_apply(st, ctx, id, inputs.as_ref()),
    )
    .await?)
}

/// `POST …/executions/resume/by-ids`' body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkResumeByIds {
    /// At most 1000 execution ids.
    pub ids: Vec<Uuid>,
    /// The `onResume` inputs, a JSON object, given to EVERY resumed
    /// execution (Kestra's semantic) and checked against each one's own
    /// waiting `Pause`. Omit for none. FILE inputs cannot be sent here.
    #[schema(value_type = Option<Object>)]
    pub inputs: Option<serde_json::Value>,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/resume/by-ids",
    summary = "Resume executions by IDs",
    tag = "workflow",
    params(WorkspacePath),
    request_body = BulkResumeByIds,
    responses(
        (status = 200, description = "Every listed execution was resumed.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was resumed: `too_many` (more than 1000 ids), `inputs` that is not a JSON object, or an `invalids` list naming every id that is missing, not yours to manage, not `PAUSED`, waiting only on a `LoopUntil`, or whose waiting Pause refuses the inputs.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Resume several paused executions, all or none (package 7f).
async fn resume_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<BulkResumeByIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    resume_bulk(&st, &ctx, body.ids, body.inputs).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/resume/by-query",
    summary = "Resume executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery),
    request_body(content = StartExecutionRequest, description = "Optional. `inputs`: the `onResume` inputs given to every matched execution."),
    responses(
        (status = 200, description = "Every matched execution was resumed.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was resumed: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Resume every execution a filter matches, all or none (package 7f).
async fn resume_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    body: Option<Json<StartExecutionRequest>>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    resume_bulk(&st, &ctx, ids, body.and_then(|Json(b)| b.inputs)).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/resume/validate",
    summary = "Validate resume inputs",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    request_body(
        description = "The inputs a resume would be given, as the resume's body: none, JSON (`StartExecutionRequest`, at most 2 MiB; no `Content-Type` is read as JSON) or `multipart/form-data` (`StartExecutionMultipart`). A file part is read and dropped: nothing is stored.",
        content(
            (StartExecutionRequest = "application/json"),
            (StartExecutionMultipart = "multipart/form-data"),
        ),
    ),
    responses(
        (status = 200, description = "Every `onResume` input of the first waiting Pause, with the start check's errors; an empty body answers each with its default; an empty list when the execution is paused by hand or the Pause has no `onResume`. Nothing is stored: a file part is read and dropped, and its value is its file name. No audit. A SECRET input's `value` is `******`. `id` and `namespace` are the flow's.", body = ValidateInputsDto),
        (status = 400, description = "`inputs` is not a JSON object, or a multipart part names no `onResume` input of the waiting Pause, names one twice, carries a file for a non-`FILE` input or with an extension that input does not allow, or is not readable.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission (the resume's), or the workflows module is disabled for this workspace.", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace; or its flow is in the trash, or no longer exists at all, as the resume answers.", body = egret_core::http::ErrorBody),
        (status = 409, description = "`not_paused`: the execution is not PAUSED.", body = egret_core::http::ErrorBody),
        (status = 413, description = "A part or the body is over its cap, as the resume's.", body = egret_core::http::ErrorBody),
        (status = 415, description = "A `Content-Type` that is neither `application/json` nor `multipart/form-data`.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Check the inputs a resume would be given, without resuming (package 7c
/// D8; Kestra's `validateResume` with `uploadFiles=false`): the start's
/// validate answer for the first waiting `Pause`'s `onResume`.
#[allow(clippy::result_large_err)]
async fn validate_resume_inputs(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    req: axum::extract::Request,
) -> std::result::Result<Json<ValidateInputsDto>, axum::response::Response> {
    use axum::response::IntoResponse as _;
    require_exec(&st, &ctx, id, WF_MANAGE)
        .await
        .map_err(core_refusal)?;
    let ws = ctx.workspace_id.0;
    let before = st.executions.get(ws, id).await.map_err(core_refusal)?;
    live_flow_of(&st, ws, &before).await.map_err(core_refusal)?;
    if crate::worker::from_wire(&before.execution.state) != Some(RunState::Paused) {
        return Err(ExecOpError::not_paused(id, &before.execution.state).into_response());
    }
    let waiting = waiting_of(&before).map_err(core_refusal)?;
    let (task_id, declared) = match &waiting {
        Waiting::Pause {
            task_id, on_resume, ..
        } => (Some(task_id.as_str()), on_resume.as_slice()),
        Waiting::ByHand | Waiting::LoopOnly => (None, &[][..]),
    };
    let flow = parse(&before.source).map_err(|e| {
        core_refusal(Error::Internal(anyhow::anyhow!(
            "execution {id}: its frozen source does not parse: {}",
            e.message
        )))
    })?;
    let posted = if is_multipart(req.headers()) {
        let owner = match task_id {
            Some(t) => format!("the Pause `{t}`"),
            None => format!("execution {id}, which waits on no Pause task,"),
        };
        let Uploaded { inputs, .. } =
            receive_parts(ws, &flow, declared, &owner, &PartSink::Discard, req).await?;
        serde_json::Value::Object(inputs)
    } else {
        let body = read_json_body(&st, req).await?;
        start_inputs(body.map(Json)).map_err(core_refusal)?
    };
    Ok(Json(inputs_answer(
        declared_resume_inputs(&before.source, task_id),
        &flow,
        declared,
        &posted,
    )))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/replay",
    summary = "Replay execution", description = "Replays a finished execution with the same input, creating a new execution.",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id to replay"),
        ReplayQuery,
    ),
    request_body(
        description = "Optional. With no body, a body without `inputs`, or `\"inputs\": null`, the new execution reuses the replayed execution's own inputs (SECRET values included). With `inputs`, they REPLACE them and are checked against the chosen source's `inputs:`, as a start's are. **JSON** (`StartExecutionRequest`, at most 2 MiB; no `Content-Type` is read as JSON). **`multipart/form-data`** (`StartExecutionMultipart`, as the start's: each part is named by an input id, a part with a file name is that `FILE` input's file, stored under the NEW execution; at most `workflow.storage.max_file_bytes` + 1 MiB in total). A multipart caller builds the body itself, as for the start.",
        content(
            (StartExecutionRequest = "application/json"),
            (StartExecutionMultipart = "multipart/form-data"),
        ),
    ),
    responses(
        (status = 201, description = "A NEW execution of the chosen source, linked by `replayed_from_execution_id`, with the label `system.replay: true` and `attempt_number + 1`. Without `taskRunId` it runs from the start. With `taskRunId`, the runs before that task run are copied with their outputs and the run, its ancestors and what follows it run again (Kestra's replay). The old execution is untouched. The body is the new execution — read its `id`.", body = ExecutionDto),
        (status = 400, description = "`invalid_source`: `source` is not `frozen`, `current` or `version:N` (N ≥ 1), `revision` is not an integer ≥ 1, or both are given. `replay_breakpoints_unsupported`: `breakpoints` was given (not supported yet). `replay_task_not_in_source`: a task the new execution keeps or runs again is missing from the chosen source, sits under another parent or list there, or is of another kind (the message names the task). No code: the execution is a **loop iteration** (replay its loop root instead); `taskRunId` is a run inside an iteration of one of its `Loop` runs (the message names the `Loop` task and its run, to replay from instead); `inputs` is not a JSON object, or an input is refused by the start check, or a multipart part is refused (the message names the input); the **flow's current draft** does not parse, so whether it is disabled cannot be decided; the chosen source does not plan or uses a task type this deployment does not serve; or it runs `egret.sql` and the caller is not the flow's creator.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "`task_run_not_found`: `taskRunId` is not a run of this execution (another execution's, another workspace's, one a restart removed, or not a UUID). `flow_version_not_found`: the flow has no published version N. No code: no such execution in this workspace, indistinguishably from one that never existed — **or its flow is in the trash, or no longer exists at all**. A replay is a run of the flow and answers to the flow's current state.", body = egret_core::http::ErrorBody),
        (status = 409, description = "Nothing is written. No code: the execution has not finished, **or its flow is disabled** (by the `state` column or by its own YAML's `disabled: true`), or the chosen source (`current` or `version:N`) itself says `disabled: true`, as Kestra refuses a disabled revision. With `taskRunId`: `inside_working_directory` (the run is inside a `WorkingDirectory`; replay from the block's own run), `files_pruned` (the retention pruner deleted the files of the execution or of one it was replayed from), `after_execution_running` (its `afterExecution:` tasks still run).", body = egret_core::http::ErrorBody),
        (status = 413, description = "An uploaded file is over `workflow.storage.max_file_bytes`, a text part is over 1 MiB, or the JSON body is over 2 MiB. Nothing is created.", body = egret_core::http::ErrorBody),
        (status = 415, description = "A `Content-Type` that is neither `application/json` nor `multipart/form-data`.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
        (status = 503, description = "Internal storage failed while an uploaded file was being stored. Nothing is created; the request can be retried.", body = egret_core::http::ErrorBody),
    ),
)]
/// Run a finished execution again, whole or from one of its task runs, on a
/// chosen source, with its own inputs or new ones (package 7b).
///
/// # Which source runs
///
/// `source=frozen`, the default, is the replayed execution's own copy
/// (`workflow.executions.source`), not a re-read of the draft:
/// `worker::replay::spawn_due` takes the same decision for the
/// `CREATE_NEW_EXECUTION` replacement -- *"a replay that picked up an edit
/// made since would be a different flow with the same trace."*
/// `source=current` is the flow's draft and `source=version:N` (Kestra's
/// `revision=N`) a published version: chosen by the caller, never by
/// default. The source is read once, here, before any transaction (a
/// multipart body is stored against its inputs, S6); the worker judges
/// that same text inside its transaction: the `egret.sql` gate with the
/// caller, the input check, the plan and the copy's match (D5, D8).
///
/// # The link is `replayed_from_execution_id`, not a parent
///
/// `replay::spawn_due` links its replacement with `parent_execution_id` set and
/// `parent_run_ix` NULL. That slot is **one per execution and already spoken
/// for**: migration 0138's `workflow_executions_loop_run_idx` is
/// `UNIQUE (parent_execution_id, parent_run_ix, loop_index) NULLS NOT DISTINCT
/// WHERE parent_execution_id IS NOT NULL`, so `(X, NULL, NULL)` can exist once,
/// and `spawn_due` reads exactly that to answer "it already exists". A manual
/// replay that took the slot would make a later retry-replay of the same
/// execution fail a unique constraint, and a second manual replay fail one too.
///
/// So the replacement has no parent, and the link has a column of its own:
/// `replayed_from_execution_id` (migration 0166, W9a spec §4.4 item 3),
/// written by the worker in one transaction with the row. It is what lets a
/// replay read its source's files. The audit record carries both ids.
///
/// # Not a loop iteration
///
/// An iteration (`parent_execution_id` with a `loop_index`) is refused (400)
/// naming its loop root: it is a part of the root's run, `replay::spawn_due`
/// never replays one, and a replay of it would be a top-level run of the
/// loop's body alone. A `taskRunId` inside an iteration is refused naming
/// the `Loop` run to replay from (D9).
///
/// # Terminal only
///
/// A non-terminal execution is refused (409) rather than replayed: two RUNNING
/// executions of one flow, a replay and its original, would be in flight at
/// once. `RunState::is_terminal` is the predicate -- read through
/// `worker::from_wire`, which is derived from `RunState::ALL`, so a state added
/// to the enum is classified here without anyone remembering to come back.
/// The worker checks it again under the execution's lock.
#[allow(clippy::result_large_err)]
async fn replay_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<ReplayQuery>,
    req: axum::extract::Request,
) -> std::result::Result<(StatusCode, Json<ExecutionDto>), axum::response::Response> {
    use axum::response::IntoResponse as _;
    let op = |e: ExecOpError| e.into_response();
    require_exec(&st, &ctx, id, WF_MANAGE)
        .await
        .map_err(core_refusal)?;
    // Spec Q3: refused before anything is read, so it writes nothing.
    if q.breakpoints.is_some() {
        return Err(op(ExecOpError::Coded(
            StatusCode::BAD_REQUEST,
            REPLAY_BREAKPOINTS_UNSUPPORTED_CODE,
            "breakpoints are not supported yet; they arrive with their own package, after 7c \
             (pause and resume)"
                .into(),
        )));
    }
    let choice = source_choice(q.source.as_deref(), q.revision.as_deref()).map_err(op)?;
    let ws = ctx.workspace_id.0;
    let detail = st.executions.get(ws, id).await.map_err(core_refusal)?;
    let source = replay_gate(&st, ws, id, &detail, choice)
        .await
        .map_err(op)?;

    // Which replay (D2, D9). The scoped read answers for this execution's
    // runs; a run of another execution is looked for under its `Loop` runs.
    let kind = match q.task_run_id.as_deref() {
        None => crate::worker::ReplayKind::Whole,
        Some(raw) => {
            let not_found = || op(ExecOpError::task_run_not_found(id, raw));
            let task_run = Uuid::parse_str(raw).map_err(|_| not_found())?;
            let own = detail
                .runs
                .iter()
                .any(|r| r.id == task_run && r.history.as_array().is_some_and(|h| !h.is_empty()));
            if own {
                crate::worker::ReplayKind::FromTaskRun(task_run)
            } else {
                match st
                    .executions
                    .loop_run_holding(ws, id, task_run)
                    .await
                    .map_err(core_refusal)?
                {
                    Some((loop_run, loop_task)) => {
                        return Err(core_refusal(Error::InvalidInput(format!(
                            "task run {task_run} is inside an iteration of the Loop \
                             `{loop_task}` (task run {loop_run}) of execution {id}; replay \
                             execution {id} from that Loop task run instead"
                        ))));
                    }
                    None => return Err(not_found()),
                }
            }
        }
    };

    // The body (D7). The new execution's id is chosen first: a multipart
    // body's files are stored under it.
    let new_id = Uuid::new_v4();
    let (inputs, input_files, uploaded_for) = if is_multipart(req.headers()) {
        let parsed = parse(&source).map_err(|e| {
            core_refusal(Error::InvalidInput(format!(
                "the flow does not parse: {}",
                e.message
            )))
        })?;
        let Uploaded { inputs, files } = receive_parts(
            ws,
            &parsed,
            &parsed.inputs,
            "the flow",
            &PartSink::Start { execution: new_id },
            req,
        )
        .await?;
        let uploaded_for = (!files.is_empty()).then_some(parsed);
        (
            crate::worker::ReplayInputs::Replace(serde_json::Value::Object(inputs)),
            files,
            uploaded_for,
        )
    } else {
        let inputs = match read_json_body(&st, req).await?.and_then(|b| b.inputs) {
            None | Some(serde_json::Value::Null) => crate::worker::ReplayInputs::Reuse,
            Some(v) => crate::worker::ReplayInputs::Replace(
                start_inputs(Some(Json(StartExecutionRequest { inputs: Some(v) })))
                    .map_err(core_refusal)?,
            ),
        };
        (inputs, Vec::new(), None)
    };
    let replacement = replay_write(
        &st,
        &ctx,
        id,
        choice,
        &source,
        kind,
        inputs,
        input_files,
        new_id,
    )
    .await
    .map_err(op);
    // Nothing was created: what the body stored goes too.
    if let (Err(_), Some(parsed)) = (&replacement, &uploaded_for) {
        discard_sink(ws, parsed, &PartSink::Start { execution: new_id }).await;
    }
    let replacement = replacement?;
    let detail = st
        .executions
        .get(ws, replacement)
        .await
        .map_err(core_refusal)?;
    Ok((
        StatusCode::CREATED,
        Json(ExecutionDto::new(
            detail,
            true,
            st.trigger_flags.worker_enabled,
        )),
    ))
}

/// A replay's route-level refusals, read-only: the single route and the bulk
/// pre-flight ([`replay_check`]) BOTH call this. A loop iteration (400), the
/// flow's state ([`startable_flow`]), an execution that has not ended
/// ([`replayable_state`]), the source and its own `disabled:`. The answer is
/// the text of the source it replays on. The worker's own refusals are
/// [`replay_write`]'s, pre-screened by `worker::replay_would_refuse`.
async fn replay_gate(
    st: &WorkflowState,
    ws: Uuid,
    id: Uuid,
    detail: &ExecutionDetail,
    choice: SourceChoice,
) -> std::result::Result<String, ExecOpError> {
    // **A loop iteration is not replayed** (user ruling, W9a Task 3 fix round
    // 1): it is a part of its loop root's run, not a run of the flow, and
    // `replay::spawn_due` never replays one either. Its loop root is.
    if let (Some(root), Some(index)) = (
        detail.execution.parent_execution_id,
        detail.execution.loop_index,
    ) {
        return Err(Error::InvalidInput(format!(
            "execution {id} is iteration {index} of a Loop in execution {root}, not a run of \
             the flow, and cannot be replayed on its own; replay its loop root {root}"
        ))
        .into());
    }
    // **The same gate `start_flow_execution` passes** (fix round 1): a replay
    // is a run of the flow, so it answers to the flow's current state. An
    // execution whose `flow_id` is NULL names no flow (purged, KI-119), so
    // neither door can be asked: refused, as a stronger "gone" than the trash.
    let flow_id = detail
        .execution
        .flow_id
        .ok_or_else(|| Error::NotFound("flow".into()))?;
    let flow = startable_flow(st, ws, flow_id).await?;
    if !replayable_state(&detail.execution.state) {
        return Err(Error::Conflict(format!(
            "execution {id} is {} and has not finished; only a terminal execution can be replayed",
            detail.execution.state
        ))
        .into());
    }
    let source = source_text(st, ws, detail, &flow, choice).await?;
    refuse_disabled_source(choice, &source)?;
    Ok(source)
}

/// Whether an execution in this state (wire spelling) has ended. An unknown
/// spelling is refused with the non-terminal ones rather than treated as
/// terminal: guessing "finished" is the over-accepting half.
fn replayable_state(state: &str) -> bool {
    crate::worker::from_wire(state).is_some_and(RunState::is_terminal)
}

/// The replay and its audit: the new execution's id. Every refusal of the
/// worker is the answer's.
#[allow(clippy::too_many_arguments)]
async fn replay_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    choice: SourceChoice,
    source: &str,
    kind: crate::worker::ReplayKind,
    inputs: crate::worker::ReplayInputs,
    input_files: Vec<crate::storage::StoredFile>,
    new_id: Uuid,
) -> std::result::Result<Uuid, ExecOpError> {
    let ws = ctx.workspace_id.0;
    let inputs_replaced = matches!(inputs, crate::worker::ReplayInputs::Replace(_));
    let replacement = crate::worker::replay_execution(
        &st.db.pool,
        &crate::worker::ReplayRequest {
            workspace_id: ws,
            from: id,
            source,
            kind,
            inputs,
            started_by: ctx.principal.user_id.0,
            id: new_id,
            input_files,
        },
    )
    .await?
    .map_err(|r| {
        ExecOpError::from_replay_refusal(
            id,
            r,
            match kind {
                crate::worker::ReplayKind::FromTaskRun(t) => Some(t),
                _ => None,
            },
        )
    })?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:replay",
        "workflow_execution",
        Some(replacement.to_string()),
        // Both ids, the run, the source and whether the inputs were replaced;
        // never the inputs themselves.
        serde_json::json!({
            "replayed_from": id,
            "replacement": replacement,
            "task_run_id": match kind {
                crate::worker::ReplayKind::FromTaskRun(t) => Some(t),
                _ => None,
            },
            "source": choice.wire(),
            "inputs_replaced": inputs_replaced,
        }),
    ));
    Ok(replacement)
}

/// Bulk pre-flight of a replay for one id: read-only. Existence and the
/// `workflow:manage` gate, [`replay_gate`] (the single route's own gates),
/// then `worker::replay_would_refuse`: the worker's `screen` and start
/// refusals the write applies under the lock, shared with it. A bulk replay is
/// the default one, the whole execution with its own inputs (no `taskRunId`:
/// Kestra's `replay/by-ids` takes none).
async fn replay_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    choice: SourceChoice,
) -> std::result::Result<(), bulk::Invalid> {
    let ws = ctx.workspace_id.0;
    if let Err(e) = require_exec(st, ctx, id, WF_MANAGE).await {
        return Err(invalid_id(id, rerun_reason(&ExecOpError::Core(e))));
    }
    let detail = st
        .executions
        .get(ws, id)
        .await
        .map_err(|e| invalid_id(id, rerun_reason(&ExecOpError::Core(e))))?;
    // Both are refused by the gate too; named here so the reason says which.
    if detail.execution.parent_execution_id.is_some() && detail.execution.loop_index.is_some() {
        return Err(invalid_id(id, "loop iteration"));
    }
    if !replayable_state(&detail.execution.state) {
        return Err(invalid_id(id, "not finished"));
    }
    let source = replay_gate(st, ws, id, &detail, choice)
        .await
        .map_err(|e| invalid_id(id, rerun_reason(&e)))?;
    let req = crate::worker::ReplayRequest {
        workspace_id: ws,
        from: id,
        source: &source,
        kind: crate::worker::ReplayKind::Whole,
        inputs: crate::worker::ReplayInputs::Reuse,
        started_by: ctx.principal.user_id.0,
        id: Uuid::new_v4(),
        input_files: Vec::new(),
    };
    let mut conn = st
        .db
        .pool
        .acquire()
        .await
        .map_err(|_| invalid_id(id, "could not be checked"))?;
    match crate::worker::replay_would_refuse(&mut conn, &req).await {
        Ok(None) => Ok(()),
        Ok(Some(r)) => Err(invalid_id(id, replay_refused_reason(&r))),
        Err(e) => Err(invalid_id(id, worker_error_reason(&e))),
    }
}

/// The default replay and its audit for one execution, as a core error (what
/// a bulk apply reports). The caller has run [`replay_check`].
async fn replay_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    choice: SourceChoice,
) -> EgretResult<()> {
    let ws = ctx.workspace_id.0;
    let detail = st.executions.get(ws, id).await?;
    let source = replay_gate(st, ws, id, &detail, choice)
        .await
        .map_err(op_error_to_core)?;
    replay_write(
        st,
        ctx,
        id,
        choice,
        &source,
        crate::worker::ReplayKind::Whole,
        crate::worker::ReplayInputs::Reuse,
        Vec::new(),
        Uuid::new_v4(),
    )
    .await
    .map(|_| ())
    .map_err(op_error_to_core)
}

async fn replay_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    choice: SourceChoice,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    Ok(bulk::bulk_apply(
        ids,
        |id| replay_check(st, ctx, id, choice),
        |id| replay_apply(st, ctx, id, choice),
    )
    .await?)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/replay/by-ids",
    summary = "Replay executions by IDs",
    tag = "workflow",
    params(WorkspacePath, BulkRerunQuery),
    request_body = BulkIds,
    responses(
        (status = 200, description = "Every listed execution was replayed from the start into a NEW execution, with its own inputs (the default replay of the single route; no `taskRunId`).", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was replayed: `too_many` (more than 1000 ids), an invalid `source`/`revision`/`latestRevision`, or an `invalids` list naming every id that is missing, not yours to manage, a loop iteration, not finished, or that the chosen source cannot run.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Replay several executions, all or none (package 7f; Kestra `POST /replay/by-ids`).
async fn replay_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<BulkRerunQuery>,
    Json(body): Json<BulkIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    let choice = bulk_source_choice(&q)?;
    replay_bulk(&st, &ctx, body.ids, choice).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/replay/by-query",
    summary = "Replay executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery, BulkRerunQuery),
    responses(
        (status = 200, description = "Every matched execution was replayed into a new execution.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was replayed: `too_many` (the filter matches more than 1000), an invalid source, or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Replay every execution a filter matches, all or none (package 7f).
async fn replay_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Query(r): Query<BulkRerunQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let choice = bulk_source_choice(&r)?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    replay_bulk(&st, &ctx, ids, choice).await
}

/// `POST .../executions/{id}/kill`'s query.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
pub struct KillQuery {
    /// Also kill the execution's child executions -- its `Loop` iterations
    /// and its `Subflow` children, recursively (default `true`). A replay of
    /// it, or an execution a Flow trigger fired on it, is not a child. With
    /// `false`, the children run on, and what they report when they end
    /// changes nothing in the killed parent.
    pub cascade: Option<bool>,
}

/// `ErrorBody.code` of the kill route's 409 (spec D3).
pub const EXECUTION_TERMINATED_CODE: &str = "execution_terminated";

/// `ErrorBody.code` of the kill route's RETRYABLE 409 (end hooks #2b, B3 fix
/// round 1, I1): the execution has ended and its `afterExecution:` is still
/// running, but its only live task is a block being prepared or finished,
/// which cannot be killed until that step has landed. Nothing is written.
pub const KILL_NOT_APPLIED_CODE: &str = "kill_not_applied";

/// The kill route's error: every [`egret_core::Error`], plus the coded 409.
#[derive(Debug)]
pub enum KillError {
    Core(Error),
    /// The execution is terminal, in this state.
    Terminated(Uuid, String),
    /// The execution is terminal and its `afterExecution:` runs, but the kill
    /// could not be applied now ([`crate::worker::KillOutcome::NotApplied`]):
    /// a retryable 409 with [`KILL_NOT_APPLIED_CODE`].
    NotApplied(Uuid),
}

impl From<Error> for KillError {
    fn from(e: Error) -> Self {
        KillError::Core(e)
    }
}

impl axum::response::IntoResponse for KillError {
    fn into_response(self) -> axum::response::Response {
        match self {
            KillError::Core(e) => e.into_response(),
            KillError::Terminated(id, state) => (
                StatusCode::CONFLICT,
                Json(egret_core::http::ErrorBody {
                    error: Error::Conflict(format!(
                        "execution {id} is {state} and has already ended; there is nothing to kill"
                    ))
                    .to_string(),
                    code: Some(EXECUTION_TERMINATED_CODE.to_string()),
                    details: None,
                }),
            )
                .into_response(),
            KillError::NotApplied(id) => (
                StatusCode::CONFLICT,
                Json(egret_core::http::ErrorBody {
                    error: Error::Conflict(format!(
                        "execution {id}: the kill did not apply: an afterExecution block is \
                         being prepared or finished; retry"
                    ))
                    .to_string(),
                    code: Some(KILL_NOT_APPLIED_CODE.to_string()),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/kill",
    summary = "Kill execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        KillQuery,
    ),
    responses(
        (status = 202, description = "The kill is recorded. The body is the execution afterwards: `KILLING` while a running task still has to be stopped by a worker (it then becomes `KILLED` on its own), or `KILLED` if nothing was running. Every run that was retrying, paused or not yet started is `KILLED` already. On an execution that has already ended but whose `afterExecution:` tasks still run, only those tasks are killed: the body keeps the execution's own final state (e.g. `SUCCESS`). On an execution that has already ended with no `afterExecution:` task running, `cascade=true` (the default, as in Kestra) is accepted too: the execution is left as it is and only its still-live `Loop` iterations and `Subflow` children are killed.", body = ExecutionDto),
        (status = 400, description = "`cascade` is not `true` or `false`", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed", body = egret_core::http::ErrorBody),
        (status = 409, description = "The execution has already ended, none of its `afterExecution:` tasks is running and `cascade` is `false` (code `execution_terminated`; with `cascade` -- the default -- the same kill is accepted, see 202), or its `afterExecution:` kill cannot apply yet because a block is being prepared or finished (code `kill_not_applied`; retry). Nothing is written.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Kill an execution, or the `afterExecution:` tasks of one that has ended.
///
/// Tasks retrying, paused or not yet started end `KILLED` at once; a running
/// task is stopped by a worker -- the one running it, or the next one to claim
/// it -- and the execution is `KILLING` until it has. With `cascade` (the default) its `Loop` iterations
/// and `Subflow` child executions are killed the same way. On an ended
/// execution whose `afterExecution:` tasks still run, only those are killed
/// and the execution's state is not changed; the audit `outcome` is then that
/// state, with `after_execution` saying what happened to the tasks.
async fn kill_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<KillQuery>,
) -> std::result::Result<(StatusCode, Json<ExecutionDto>), KillError> {
    // Workflow kill spec §3. The scoped read keeps a foreign id from ever
    // reaching the worker. The terminal check is `worker::kill_execution`'s
    // alone, under the execution's lock: since end hooks #2b (the user's
    // answer to Q3, 2026-10-27) a terminal execution whose `afterExecution:`
    // is still running is killable, and only its plan can tell.
    require_exec(&st, &ctx, id, WF_MANAGE).await?;
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    kill_write(
        &st,
        &ctx,
        id,
        q.cascade.unwrap_or(true),
        &before.execution.state,
    )
    .await?;
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(ExecutionDto::new(
            detail,
            true,
            st.trigger_flags.worker_enabled,
        )),
    ))
}

/// The kill and its audit, with the single route's coded refusals.
async fn kill_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    cascade: bool,
    from_state: &str,
) -> std::result::Result<(), KillError> {
    let (outcome, forced) =
        crate::worker::kill_execution_reporting(&st.db.pool, ctx.workspace_id.0, id, cascade)
            .await?;
    // `after_execution`: a kill of the post-terminal phase (Q3) leaves the
    // execution's state alone, so the outcome is the execution's own state
    // and the record says what happened to the phase.
    let (outcome, after_execution) = match outcome {
        crate::worker::KillOutcome::Killing => (RunState::Killing, None),
        crate::worker::KillOutcome::Killed => (RunState::Killed, None),
        crate::worker::KillOutcome::AfterExecution { state, stopped } => (
            state,
            Some(if stopped {
                RunState::Killed
            } else {
                RunState::Killing
            }),
        ),
        // Item 12: an ended execution killed with `cascade` -- its own state
        // is untouched and its live children were killed.
        crate::worker::KillOutcome::EndedCascaded(s) => (s, None),
        crate::worker::KillOutcome::Terminated(s) => {
            return Err(KillError::Terminated(id, s.wire().to_string()));
        }
        crate::worker::KillOutcome::NotApplied(_) => return Err(KillError::NotApplied(id)),
    };
    let mut audited = serde_json::json!({
        "from_state": from_state,
        "cascade": cascade,
        "outcome": outcome.wire(),
    });
    if let Some(phase) = after_execution {
        audited["after_execution"] = serde_json::Value::String(phase.wire().to_string());
    }
    // Debt D4: only when the kill closed an execution it could not load by
    // force, so every other record keeps its shape.
    if forced {
        audited["forced"] = serde_json::Value::Bool(true);
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_execution:kill",
        "workflow_execution",
        Some(id.to_string()),
        audited,
    ));
    Ok(())
}

/// Bulk pre-flight of a kill for one id: read-only. Existence and the
/// `workflow:manage` gate, then the worker's own refusal
/// ([`worker::kill_would_refuse`](crate::worker::kill_would_refuse), the
/// `kill_refusal` rule the write applies under the lock: ended with no
/// `afterExecution:` run live). With `cascade` that refusal is accepted, as
/// the single kill does (an ended execution is left as it is and its live
/// descendants are killed); only `cascade=false` reports "already ended".
/// A kill that still cannot apply (`NotApplied`, a retryable race) is the
/// apply's.
async fn kill_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ws: Uuid,
    id: Uuid,
    cascade: bool,
) -> std::result::Result<(), bulk::Invalid> {
    if let Err(e) = require_exec(st, ctx, id, WF_MANAGE).await {
        return Err(invalid_id(id, gate_reason(&ExecOpError::Core(e))));
    }
    let mut conn = st
        .db
        .pool
        .acquire()
        .await
        .map_err(|_| invalid_id(id, "could not be checked"))?;
    match crate::worker::kill_would_refuse(&mut conn, ws, id).await {
        Ok(None) => Ok(()),
        Ok(Some(_)) if cascade => Ok(()),
        Ok(Some(_)) => Err(invalid_id(id, "already ended")),
        Err(Error::NotFound(_)) => Err(invalid_id(id, "not found")),
        Err(_) => Err(invalid_id(id, "could not be checked")),
    }
}

/// The kill and its audit for one execution, as a core error (what a bulk
/// apply reports). The caller has run [`kill_check`].
async fn kill_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    cascade: bool,
) -> EgretResult<()> {
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    kill_write(st, ctx, id, cascade, &before.execution.state)
        .await
        .map_err(|e| match e {
            KillError::Core(e) => e,
            KillError::Terminated(..) => Error::Conflict("already ended".to_string()),
            KillError::NotApplied(_) => {
                Error::Conflict("the kill did not apply yet; retry".to_string())
            }
        })
}

async fn kill_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    cascade: bool,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    let ws = ctx.workspace_id.0;
    Ok(bulk::bulk_apply(
        ids,
        |id| kill_check(st, ctx, ws, id, cascade),
        |id| kill_apply(st, ctx, id, cascade),
    )
    .await?)
}

/// `DELETE …/executions/kill/by-ids`' body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BulkKillByIds {
    /// At most 1000 execution ids.
    pub ids: Vec<Uuid>,
    /// As the single route's `cascade` (default `true`).
    pub cascade: Option<bool>,
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/executions/kill/by-ids",
    summary = "Kill executions by IDs",
    tag = "workflow",
    params(WorkspacePath),
    request_body = BulkKillByIds,
    responses(
        (status = 200, description = "Every listed execution was killed (as the single route: `KILLING` while a worker still has to stop a task, else `KILLED`).", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was killed: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, not yours to manage, or already ended (with `cascade=false`; by default an ended execution is accepted and its live descendants are killed).", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Kill several executions, all or none (package 7f; Kestra `DELETE /kill/by-ids`).
async fn kill_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<BulkKillByIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    kill_bulk(&st, &ctx, body.ids, body.cascade.unwrap_or(true)).await
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/workflows/executions/kill/by-query",
    summary = "Kill executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery, KillQuery),
    responses(
        (status = 200, description = "Every matched execution was killed.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was killed: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Kill every execution a filter matches, all or none (package 7f).
async fn kill_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Query(k): Query<KillQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    kill_bulk(&st, &ctx, ids, k.cascade.unwrap_or(true)).await
}

// ---------- Execution operations (package 7a, spec D10, D11, D13) ----------

/// `ErrorBody.code`s of the three execution-operation routes.
pub const NOT_RESTARTABLE_CODE: &str = "not_restartable";
pub const NOTHING_TO_RESTART_CODE: &str = "nothing_to_restart";
pub const AFTER_EXECUTION_RUNNING_CODE: &str = "after_execution_running";
pub const FILES_PRUNED_CODE: &str = "files_pruned";
pub const STATE_UNCHANGED_CODE: &str = "state_unchanged";
pub const INSIDE_WORKING_DIRECTORY_CODE: &str = "inside_working_directory";

/// `ErrorBody.code`s of the replay and restart routes' source choice and copy
/// (package 7b, spec D11-D13).
pub const INVALID_SOURCE_CODE: &str = "invalid_source";
pub const REPLAY_BREAKPOINTS_UNSUPPORTED_CODE: &str = "replay_breakpoints_unsupported";
pub const REPLAY_TASK_NOT_IN_SOURCE_CODE: &str = "replay_task_not_in_source";
pub const FLOW_VERSION_NOT_FOUND_CODE: &str = "flow_version_not_found";
pub const TASK_RUN_NOT_FOUND_CODE: &str = "task_run_not_found";
/// Package 7c D3: a pause of an execution that is not `RUNNING` or
/// `RESTARTED`, or that has a `Pause` or `LoopUntil` already waiting (Q5).
pub const NOT_RUNNING_CODE: &str = "not_running";

/// Package 8b: an unqueue of an execution that is not `QUEUED`.
pub const NOT_QUEUED_CODE: &str = "not_queued";
/// Package 8b: an unqueue whose target state is not terminal.
pub const UNQUEUE_STATE_NOT_TERMINAL_CODE: &str = "unqueue_state_not_terminal";
/// Package 7c D5, D8: a resume or a validate of an execution that is not
/// `PAUSED`.
pub const NOT_PAUSED_CODE: &str = "not_paused";
/// Package 7c D5: inputs sent to a resume that takes none (paused by hand,
/// or a waiting `Pause` without `onResume`).
pub const RESUME_INPUTS_UNEXPECTED_CODE: &str = "resume_inputs_unexpected";
/// Package 7d D9: a delete or a labels edit of an execution that is not idle.
pub const NOT_TERMINATED_CODE: &str = "not_terminated";
/// Package 7d D9: a delete of an execution others point at; `details.executions`.
pub const HAS_DEPENDENTS_CODE: &str = "has_dependents";
/// Package 7d D9: a delete of a loop iteration or retry replacement; `details.root`.
pub const NOT_A_ROOT_CODE: &str = "not_a_root";
/// Package 7d D9: a labels edit that breaks D5's rules.
pub const INVALID_LABELS_CODE: &str = "invalid_labels";
/// Package 7d D9, Q5: `deleteLogs=false`.
pub const DELETE_LOGS_REQUIRED_CODE: &str = "delete_logs_required";

/// An `ErrorBody` that also carries `details` (package 7d D9, plan S3).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct DetailedErrorBody {
    pub error: String,
    pub code: String,
    /// `has_dependents`: `{"executions": [uuid, …], "total": n}` (at most 20
    /// named, oldest first); `not_a_root`: `{"root": uuid}`. Absent for a
    /// refusal that carries none (`not_terminated`, `delete_logs_required`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Object, required = false)]
    pub details: Option<serde_json::Value>,
}

/// Which source a replay or a restart into a new execution runs (spec D6,
/// D11): the replayed execution's frozen source, the flow's current draft,
/// or a published version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceChoice {
    Frozen,
    Current,
    Version(i32),
}

impl SourceChoice {
    /// The query spelling: `frozen`, `current` or `version:N`.
    pub fn wire(self) -> String {
        match self {
            Self::Frozen => "frozen".into(),
            Self::Current => "current".into(),
            Self::Version(n) => format!("version:{n}"),
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "frozen" => Some(Self::Frozen),
            "current" => Some(Self::Current),
            _ => s
                .strip_prefix("version:")
                .and_then(|n| n.parse::<i32>().ok())
                .filter(|n| *n >= 1)
                .map(Self::Version),
        }
    }
}

/// `source` and Kestra's `revision` (an integer N, the same as `version:N`).
/// Both at once, or a spelling outside the three, is 400 `invalid_source`.
fn source_choice(
    source: Option<&str>,
    revision: Option<&str>,
) -> std::result::Result<SourceChoice, ExecOpError> {
    let invalid = |m: String| ExecOpError::Coded(StatusCode::BAD_REQUEST, INVALID_SOURCE_CODE, m);
    match (source, revision) {
        (Some(_), Some(_)) => Err(invalid("pass `source` or `revision`, not both".to_string())),
        (None, Some(r)) => r
            .parse::<i32>()
            .ok()
            .filter(|n| *n >= 1)
            .map(SourceChoice::Version)
            .ok_or_else(|| {
                invalid(format!(
                    "`revision` must be a flow version number of 1 or more, not `{r}`"
                ))
            }),
        (Some(s), None) => SourceChoice::parse(s).ok_or_else(|| {
            invalid(format!(
                "`source` must be `frozen`, `current` or `version:N` (N of 1 or more), not `{s}`"
            ))
        }),
        (None, None) => Ok(SourceChoice::Frozen),
    }
}

/// The text of the chosen source. `flow` is the execution's flow, already
/// through [`startable_flow`]; a version is read scoped by the workspace
/// through it, so another flow's version is `flow_version_not_found`.
async fn source_text(
    st: &WorkflowState,
    ws: Uuid,
    detail: &crate::repo::ExecutionDetail,
    flow: &crate::repo::FlowRow,
    choice: SourceChoice,
) -> std::result::Result<String, ExecOpError> {
    match choice {
        SourceChoice::Frozen => Ok(detail.source.clone()),
        SourceChoice::Current => Ok(flow.source.clone()),
        SourceChoice::Version(n) => {
            let row = match st.repo.get_version(ws, flow.id, n).await {
                Ok(row) => row,
                Err(Error::NotFound(_)) => {
                    return Err(ExecOpError::Coded(
                        StatusCode::NOT_FOUND,
                        FLOW_VERSION_NOT_FOUND_CODE,
                        format!("flow version {n}"),
                    ))
                }
                Err(e) => return Err(e.into()),
            };
            row.snapshot
                .get("source")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| {
                    Error::Internal(anyhow::anyhow!(
                        "flow version {} has no source in its snapshot",
                        row.id
                    ))
                    .into()
                })
        }
    }
}

/// A chosen source (`current` or `version:N`) whose own YAML says
/// `disabled: true` is refused 409, with [`startable_flow`]'s message: Kestra
/// loads the chosen revision and refuses it when it is disabled
/// (`FlowService.getFlowIfExecutableOrThrow`, `FlowService.java:861-880`,
/// called by the replay and restart controllers, `EC:1450`, `:1494`). The
/// frozen source is not judged here: it is what already ran, and the flow's
/// current state is [`startable_flow`]'s.
fn refuse_disabled_source(choice: SourceChoice, source: &str) -> EgretResult<()> {
    if choice == SourceChoice::Frozen {
        return Ok(());
    }
    let parsed = parse(source)
        .map_err(|e| Error::InvalidInput(format!("the flow does not parse: {}", e.message)))?;
    if parsed.disabled {
        return Err(Error::Conflict(
            "Cannot execute flow: flow is disabled.".into(),
        ));
    }
    Ok(())
}

/// The restart, task-run-state, status and replay routes' error: every
/// [`egret_core::Error`] (404, and the uncoded 400 of a loop iteration), plus
/// the coded 409s, 404s and 400s, and the coded refusals that carry
/// `details` (package 7d).
#[derive(Debug)]
pub enum ExecOpError {
    Core(Error),
    /// A refusal a client can branch on: its status, `ErrorBody.code` and message.
    Coded(StatusCode, &'static str, String),
    /// A coded refusal with `details` (plan S3).
    Detailed(StatusCode, &'static str, String, serde_json::Value),
}

impl From<Error> for ExecOpError {
    fn from(e: Error) -> Self {
        ExecOpError::Core(e)
    }
}

impl ExecOpError {
    fn conflict(code: &'static str, message: String) -> Self {
        ExecOpError::Coded(StatusCode::CONFLICT, code, message)
    }

    /// Package 7d D9: the worker's refusal of a delete, as its coded 409.
    fn from_delete_refusal(id: Uuid, r: crate::worker::DeleteRefused) -> Self {
        use crate::worker::DeleteRefused as R;
        match r {
            R::NotARoot { root } => Self::Detailed(
                StatusCode::CONFLICT,
                NOT_A_ROOT_CODE,
                format!(
                    "execution {id} is part of the run of execution {root} (a loop iteration or a \
                     retry) and is deleted with it; delete execution {root} instead"
                ),
                serde_json::json!({ "root": root }),
            ),
            R::NotIdle { execution, state } if execution == id => Self::conflict(
                NOT_TERMINATED_CODE,
                format!(
                    "execution {id} is {state} or still has running tasks (afterExecution \
                     included); kill it first, then delete it"
                ),
            ),
            R::NotIdle { execution, .. } => Self::conflict(
                NOT_TERMINATED_CODE,
                format!(
                    "execution {execution}, part of the run of execution {id}, is still running; \
                     kill execution {id} first, then delete it"
                ),
            ),
            // Plan S9 (a): the outbox row would cascade away unheard.
            R::ListenersPending => Self::conflict(
                NOT_TERMINATED_CODE,
                format!(
                    "execution {id} has just ended and its Flow triggers have not all heard it \
                     yet; try again in a minute"
                ),
            ),
            R::HasDependents { executions, total } => Self::Detailed(
                StatusCode::CONFLICT,
                HAS_DEPENDENTS_CODE,
                format!(
                    "{total} other execution(s) point at execution {id} (subflow children, \
                     replays or restarts into a new execution), among them {}; delete those first",
                    executions
                        .iter()
                        .map(Uuid::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                serde_json::json!({ "executions": executions, "total": total }),
            ),
        }
    }

    /// Package 7c D5, D8: a resume or a validate of an execution that is not
    /// `PAUSED`.
    fn not_paused(id: Uuid, state: &str) -> Self {
        Self::conflict(
            NOT_PAUSED_CODE,
            format!(
                "execution {id} is {state}, not PAUSED; only a paused execution can be resumed"
            ),
        )
    }

    /// A loop iteration is a part of its root's run: 400, naming the root, as
    /// replay's refusal does.
    fn loop_iteration(id: Uuid, root: Uuid, what: &str) -> Self {
        ExecOpError::Core(Error::InvalidInput(format!(
            "execution {id} is an iteration of a Loop in execution {root}, not a run of the \
             flow, and {what} on its own; use its loop root {root}"
        )))
    }

    fn from_restart_refusal(id: Uuid, r: crate::worker::RestartRefused) -> Self {
        use crate::worker::RestartRefused as R;
        match r {
            R::NotRestartable(state) => Self::conflict(
                NOT_RESTARTABLE_CODE,
                format!(
                    "execution {id} is {state}; only a FAILED or PAUSED execution can be restarted"
                ),
            ),
            R::NothingToRestart => Self::conflict(
                NOTHING_TO_RESTART_CODE,
                format!("execution {id} has no FAILED or PAUSED task run to restart from"),
            ),
            R::AfterExecutionRunning => Self::after_execution(id),
            R::FilesPruned => Self::files_pruned(id),
            R::LoopIteration { root } => Self::loop_iteration(id, root, "cannot be restarted"),
        }
    }

    fn from_state_change_refusal(id: Uuid, r: crate::worker::StateChangeRefused) -> Self {
        use crate::worker::StateChangeRefused as R;
        match r {
            R::NotChangeable(state) => Self::conflict(
                NOT_RESTARTABLE_CODE,
                format!(
                    "execution {id} is {state}; its state can only be changed once the execution \
                     has ended, and not when it ended KILLED"
                ),
            ),
            R::StateUnchanged => Self::conflict(
                STATE_UNCHANGED_CODE,
                "it is already in that state; nothing would change".to_string(),
            ),
            R::LoopIteration { root } => {
                Self::loop_iteration(id, root, "its state cannot be changed")
            }
            R::NoSuchTaskRun => Self::Core(Error::NotFound("task run".into())),
            R::AfterExecutionRunning => Self::after_execution(id),
            R::FilesPruned => Self::files_pruned(id),
            R::InsideWorkingDirectory => Self::conflict(
                INSIDE_WORKING_DIRECTORY_CODE,
                "the task run is inside a WorkingDirectory, whose directory is closed; restart \
                 the execution instead, which re-runs the block whole"
                    .to_string(),
            ),
        }
    }

    /// A worker refusal of a replay or a restart into a new execution
    /// (package 7b). Nothing was written.
    /// `task_run` is the run a replay from a task was asked for, which the
    /// worker's `TaskRunNotFound` does not carry.
    fn from_replay_refusal(
        id: Uuid,
        r: crate::worker::ReplayRefused,
        task_run: Option<Uuid>,
    ) -> Self {
        use crate::executor::MatchFault;
        use crate::worker::ReplayRefused as R;
        match r {
            R::NotTerminal(state) => Self::Core(Error::Conflict(format!(
                "execution {id} is {state} and has not finished; only a terminal execution can \
                 be replayed"
            ))),
            R::LoopIteration { root } => Self::loop_iteration(id, root, "cannot be replayed"),
            R::NotRestartable(state) => Self::conflict(
                NOT_RESTARTABLE_CODE,
                format!(
                    "execution {id} is {state}; only a FAILED or PAUSED execution can be restarted"
                ),
            ),
            R::NothingToRestart => Self::conflict(
                NOTHING_TO_RESTART_CODE,
                format!("execution {id} has no FAILED or PAUSED task run to restart from"),
            ),
            R::FilesPruned => Self::files_pruned(id),
            R::AfterExecutionRunning => Self::after_execution(id),
            R::TaskRunNotFound => match task_run {
                Some(t) => Self::task_run_not_found(id, &t.to_string()),
                None => ExecOpError::Coded(
                    StatusCode::NOT_FOUND,
                    TASK_RUN_NOT_FOUND_CODE,
                    format!("a task run of execution {id}"),
                ),
            },
            R::InsideWorkingDirectory => Self::conflict(
                INSIDE_WORKING_DIRECTORY_CODE,
                "the task run is inside a WorkingDirectory, whose directory is closed; replay \
                 from the WorkingDirectory's own task run instead, which re-runs the block whole"
                    .to_string(),
            ),
            R::TaskNotInSource { task_id, why } => ExecOpError::Coded(
                StatusCode::BAD_REQUEST,
                REPLAY_TASK_NOT_IN_SOURCE_CODE,
                format!(
                    "task `{task_id}` {}; every task the new execution keeps or runs again must \
                     be in the same place, and of the same kind, in the chosen source",
                    match why {
                        MatchFault::Missing => "is not in the chosen source",
                        MatchFault::Moved =>
                            "sits under another parent or list in the chosen source",
                        MatchFault::OtherKind => "is of another kind in the chosen source",
                    }
                ),
            ),
        }
    }

    fn task_run_not_found(id: Uuid, task_run: &str) -> Self {
        ExecOpError::Coded(
            StatusCode::NOT_FOUND,
            TASK_RUN_NOT_FOUND_CODE,
            // Rendered as "not found: task run {t} in execution {id}".
            format!("task run {task_run} in execution {id}"),
        )
    }

    fn after_execution(id: Uuid) -> Self {
        Self::conflict(
            AFTER_EXECUTION_RUNNING_CODE,
            format!("execution {id} has ended but its afterExecution tasks are still running; retry when they have ended"),
        )
    }

    fn files_pruned(id: Uuid) -> Self {
        Self::conflict(
            FILES_PRUNED_CODE,
            format!("the files of execution {id} were deleted by the retention pruner; it can no longer be changed"),
        )
    }
}

impl axum::response::IntoResponse for ExecOpError {
    fn into_response(self) -> axum::response::Response {
        match self {
            ExecOpError::Core(e) => e.into_response(),
            ExecOpError::Coded(status, code, message) => {
                let error = match status {
                    StatusCode::CONFLICT => Error::Conflict(message).to_string(),
                    StatusCode::NOT_FOUND => Error::NotFound(message).to_string(),
                    _ => Error::InvalidInput(message).to_string(),
                };
                (
                    status,
                    Json(egret_core::http::ErrorBody {
                        error,
                        code: Some(code.to_string()),
                        details: None,
                    }),
                )
                    .into_response()
            }
            ExecOpError::Detailed(status, code, message, details) => {
                let error = match status {
                    StatusCode::CONFLICT => Error::Conflict(message).to_string(),
                    _ => Error::InvalidInput(message).to_string(),
                };
                (
                    status,
                    Json(DetailedErrorBody {
                        error,
                        code: code.to_string(),
                        details: Some(details),
                    }),
                )
                    .into_response()
            }
        }
    }
}

/// `POST .../executions/{id}/restart`'s query (package 7b, spec D3, D11).
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
pub struct RestartQuery {
    /// `frozen` (the default: restart in place, 200), `current` (the flow's
    /// draft) or `version:N` (published version N, N ≥ 1). Any source but
    /// `frozen` restarts into a NEW execution (201).
    pub source: Option<String>,
    /// Kestra's spelling of `version:N`: an integer N ≥ 1. Not with `source`.
    pub revision: Option<String>,
}

/// `POST .../executions/{id}/replay`'s query (package 7b, spec D2, D6, D11,
/// Q3).
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
pub struct ReplayQuery {
    /// Replay from this task run of the execution (Kestra `taskRunId`). Without
    /// it, the whole execution is replayed.
    #[serde(rename = "taskRunId")]
    pub task_run_id: Option<String>,
    /// `frozen` (default), `current`, or `version:N` (N ≥ 1).
    pub source: Option<String>,
    /// Kestra's spelling of `version:N`: an integer N ≥ 1. Not with `source`.
    pub revision: Option<String>,
    /// **Not supported** (spec Q3): any value answers 400
    /// `replay_breakpoints_unsupported`.
    pub breakpoints: Option<String>,
}

/// The four states Kestra's UI offers as the target of a state change (D11).
#[derive(Debug, Clone, Copy, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum StateChangeTarget {
    Success,
    Warning,
    Failed,
    Cancelled,
}

impl StateChangeTarget {
    fn run_state(self) -> RunState {
        match self {
            Self::Success => RunState::Success,
            Self::Warning => RunState::Warning,
            Self::Failed => RunState::Failed,
            Self::Cancelled => RunState::Cancelled,
        }
    }
}

/// Body of the task-run-state and status routes.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StateChangeBody {
    /// The state to set: `SUCCESS`, `WARNING`, `FAILED` or `CANCELLED`.
    pub state: StateChangeTarget,
}

/// A body axum's `Json` refused, mapped after the permission check as the
/// trigger and KV routes do: malformed JSON, a state outside the four (or in
/// the wrong case), an unknown field and a missing content type are all 400
/// (axum's own answer to a well-formed but wrong body is 422).
fn state_change_body_refusal(r: axum::extract::rejection::JsonRejection) -> ExecOpError {
    ExecOpError::Core(Error::InvalidInput(format!(
        "the body is not `{{\"state\": \"SUCCESS\"|\"WARNING\"|\"FAILED\"|\"CANCELLED\"}}`: {}",
        r.body_text()
    )))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/restart",
    summary = "Restart execution",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        RestartQuery,
    ),
    responses(
        (status = 200, description = "`source` absent or `frozen`: the execution was restarted in place, as Kestra restarts one: it keeps its id, its `FAILED` and `PAUSED` runs are reset, runs that ended `SUCCESS` keep their outputs and are not run again, and it carries the label `system.restarted: true` and `attempt_number + 1`. The body is its detail afterwards.", body = ExecutionDto),
        (status = 201, description = "`source=current`, `source=version:N` or `revision=N`: the restart runs in a NEW execution of the chosen source (Kestra's restart with a revision). The old execution is untouched. Its runs are copied with their outputs, the `FAILED` and `PAUSED` ones reset; the new execution carries the label `system.restarted: true`, `attempt_number + 1` and `replayed_from_execution_id` = the old id. The body is the NEW execution — read its `id`.", body = ExecutionDto),
        (status = 400, description = "`invalid_source`: `source` is not `frozen`, `current` or `version:N` (N ≥ 1), `revision` is not an integer ≥ 1, or both are given. `replay_task_not_in_source`: a task the new execution keeps or runs again is missing from the chosen source, sits under another parent or list there, or is of another kind (the message names the task). No code: the execution is a **loop iteration** (the message names its loop root, which is restarted instead); the flow runs `egret.sql` in the source that would run and the caller is not its creator (the tasks run as the creator, as for a replay); or the chosen source does not parse or plan.", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed; or its flow is in the trash or was deleted (as for a replay). `flow_version_not_found`: the flow has no published version N.", body = egret_core::http::ErrorBody),
        (status = 409, description = "Nothing is written. The flow is disabled, or the chosen source (`current` or `version:N`) itself says `disabled: true` (no code, as for a replay). `not_restartable`: the execution is not `FAILED` or `PAUSED` (the message names its state). `nothing_to_restart`: no run is `FAILED` or `PAUSED`. `after_execution_running`: the execution has ended but its `afterExecution:` tasks still run. `files_pruned`: the retention pruner deleted the files of the execution, or of an execution it was replayed from.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Restart a `FAILED` or `PAUSED` execution (Kestra's restart): in place on
/// its frozen source (the default), or into a new execution on another
/// source (package 7b, spec D3).
///
/// The scoped read keeps a foreign id from reaching the worker, which is
/// unscoped; every other check is the worker's
/// ([`worker::restart_execution`](crate::worker::restart_execution) in place,
/// [`worker::replay_execution`](crate::worker::replay_execution) into a new
/// execution), made under the execution's lock, and its answer is
/// authoritative.
async fn restart_execution(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<RestartQuery>,
) -> std::result::Result<(StatusCode, Json<ExecutionDto>), ExecOpError> {
    require_exec(&st, &ctx, id, WF_MANAGE).await?;
    let choice = source_choice(q.source.as_deref(), q.revision.as_deref())?;
    let ws = ctx.workspace_id.0;
    let before = st.executions.get(ws, id).await?;
    let target = restart_gate(&st, &ctx, id, &before, choice).await?;
    let (status, shown) = restart_write(&st, &ctx, id, choice, target, &before).await?;
    let detail = st.executions.get(ws, shown).await?;
    Ok((
        status,
        Json(ExecutionDto::new(
            detail,
            true,
            st.trigger_flags.worker_enabled,
        )),
    ))
}

/// What a restart will do, once [`restart_gate`] has passed it.
enum RestartTarget {
    /// In place, on the execution's own frozen source (200).
    InPlace,
    /// Into a new execution of this source (201).
    OnSource(String),
}

/// A restart's route-level refusals, read-only: the single route and the bulk
/// pre-flight ([`restart_check`]) BOTH call this. The frozen restart is gated
/// by [`rerun_gate`]; a restart on another source by the loop-iteration
/// refusal, the flow's state, the source and [`rerun_gate`] against it. The
/// worker's refusals (state, files, `afterExecution:`, the copy) are
/// [`restart_write`]'s, pre-screened by `worker::restart_would_refuse` /
/// `worker::replay_would_refuse`.
async fn restart_gate(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    before: &ExecutionDetail,
    choice: SourceChoice,
) -> std::result::Result<RestartTarget, ExecOpError> {
    let ws = ctx.workspace_id.0;
    let caller = ctx.principal.user_id.0;
    if choice == SourceChoice::Frozen {
        rerun_gate(st, ws, caller, before, &before.source).await?;
        return Ok(RestartTarget::InPlace);
    }
    // Into a new execution (D3). A loop iteration has no flow of its own to
    // choose a source of: refused naming its root, as the in-place restart is.
    if let (Some(root), Some(_)) = (
        before.execution.parent_execution_id,
        before.execution.loop_index,
    ) {
        return Err(ExecOpError::loop_iteration(id, root, "cannot be restarted"));
    }
    let flow_id = before
        .execution
        .flow_id
        .ok_or_else(|| Error::NotFound("flow".into()))?;
    let flow = startable_flow(st, ws, flow_id).await?;
    let source = source_text(st, ws, before, &flow, choice).await?;
    refuse_disabled_source(choice, &source)?;
    rerun_gate(st, ws, caller, before, &source).await?;
    Ok(RestartTarget::OnSource(source))
}

/// The restart and its audit. The answer is the status and the id of the
/// execution that now shows the restart (the same one in place, the new one
/// on another source).
async fn restart_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    choice: SourceChoice,
    target: RestartTarget,
    before: &ExecutionDetail,
) -> std::result::Result<(StatusCode, Uuid), ExecOpError> {
    let ws = ctx.workspace_id.0;
    let source = match target {
        RestartTarget::InPlace => {
            match crate::worker::restart_execution(&st.db.pool, id).await? {
                crate::worker::Restarted::Done => {}
                crate::worker::Restarted::Refused(r) => {
                    return Err(ExecOpError::from_restart_refusal(id, r));
                }
            }
            st.audit.emit(egret_audit::mutation_for(
                &ctx.principal,
                Some(ws),
                "workflow_execution:restart",
                "workflow_execution",
                Some(id.to_string()),
                serde_json::json!({ "from_state": before.execution.state }),
            ));
            return Ok((StatusCode::OK, id));
        }
        RestartTarget::OnSource(source) => source,
    };
    let new_id = Uuid::new_v4();
    let replaced = crate::worker::replay_execution(
        &st.db.pool,
        &crate::worker::ReplayRequest {
            workspace_id: ws,
            from: id,
            source: &source,
            kind: crate::worker::ReplayKind::RestartOnSource,
            inputs: crate::worker::ReplayInputs::Reuse,
            started_by: ctx.principal.user_id.0,
            id: new_id,
            input_files: Vec::new(),
        },
    )
    .await?
    .map_err(|r| ExecOpError::from_replay_refusal(id, r, None))?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "workflow_execution:restart",
        "workflow_execution",
        Some(replaced.to_string()),
        // Both ids, as the replay record names them: the record is filed
        // under the new execution, and `replayed_from` is the one restarted.
        serde_json::json!({
            "from_state": before.execution.state,
            "replayed_from": id,
            "replacement": replaced,
            "source": choice.wire(),
        }),
    ));
    Ok((StatusCode::CREATED, replaced))
}

/// The reason a bulk restart or replay pre-flight gives for a route-level
/// refusal. Fixed strings, no internal error text.
fn rerun_reason(e: &ExecOpError) -> &'static str {
    match e {
        ExecOpError::Core(Error::NotFound(_) | Error::Forbidden) => "not found",
        ExecOpError::Core(Error::Conflict(_)) => "flow disabled",
        ExecOpError::Core(Error::InvalidInput(_)) => "not runnable",
        ExecOpError::Coded(_, code, _) if *code == FLOW_VERSION_NOT_FOUND_CODE => {
            "flow version not found"
        }
        _ => "could not be checked",
    }
}

/// [`rerun_reason`] for a worker's refusal of a restart in place.
fn restart_refused_reason(r: &crate::worker::RestartRefused) -> &'static str {
    use crate::worker::RestartRefused as R;
    match r {
        R::NotRestartable(_) => "not restartable",
        R::NothingToRestart => "nothing to restart",
        R::AfterExecutionRunning => "after-execution running",
        R::FilesPruned => "files pruned",
        R::LoopIteration { .. } => "loop iteration",
    }
}

/// [`rerun_reason`] for a worker's refusal of a replay or a restart on a source.
fn replay_refused_reason(r: &crate::worker::ReplayRefused) -> &'static str {
    use crate::worker::ReplayRefused as R;
    match r {
        R::LoopIteration { .. } => "loop iteration",
        R::NotTerminal(_) => "not finished",
        R::NotRestartable(_) => "not restartable",
        R::NothingToRestart => "nothing to restart",
        R::FilesPruned => "files pruned",
        R::AfterExecutionRunning => "after-execution running",
        R::TaskRunNotFound | R::InsideWorkingDirectory => "could not be checked",
        R::TaskNotInSource { .. } => "task not in source",
    }
}

/// A worker pre-flight's own error (not a refusal) as a reason.
fn worker_error_reason(e: &Error) -> &'static str {
    match e {
        Error::NotFound(_) => "not found",
        Error::InvalidInput(_) => "not runnable",
        _ => "could not be checked",
    }
}

/// Bulk pre-flight of a restart for one id: read-only. Existence and the
/// `workflow:manage` gate, then [`restart_gate`] (the single route's own
/// gates), then the worker's refusal rules, which the write applies under the
/// lock and which are shared with it: `worker::restart_would_refuse` for an
/// in-place restart, `worker::replay_would_refuse` for a restart on a source.
async fn restart_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    choice: SourceChoice,
) -> std::result::Result<(), bulk::Invalid> {
    let ws = ctx.workspace_id.0;
    if let Err(e) = require_exec(st, ctx, id, WF_MANAGE).await {
        return Err(invalid_id(id, rerun_reason(&ExecOpError::Core(e))));
    }
    let before = st
        .executions
        .get(ws, id)
        .await
        .map_err(|e| invalid_id(id, rerun_reason(&ExecOpError::Core(e))))?;
    // A loop iteration is refused on every path; say so before the gates that
    // would name another reason.
    if before.execution.parent_execution_id.is_some() && before.execution.loop_index.is_some() {
        return Err(invalid_id(id, "loop iteration"));
    }
    let target = restart_gate(st, ctx, id, &before, choice)
        .await
        .map_err(|e| invalid_id(id, rerun_reason(&e)))?;
    let mut conn = st
        .db
        .pool
        .acquire()
        .await
        .map_err(|_| invalid_id(id, "could not be checked"))?;
    match target {
        RestartTarget::InPlace => {
            match crate::worker::restart_would_refuse(&mut conn, ws, id).await {
                Ok(None) => Ok(()),
                Ok(Some(r)) => Err(invalid_id(id, restart_refused_reason(&r))),
                Err(e) => Err(invalid_id(id, worker_error_reason(&e))),
            }
        }
        RestartTarget::OnSource(source) => {
            let req = crate::worker::ReplayRequest {
                workspace_id: ws,
                from: id,
                source: &source,
                kind: crate::worker::ReplayKind::RestartOnSource,
                inputs: crate::worker::ReplayInputs::Reuse,
                started_by: ctx.principal.user_id.0,
                id: Uuid::new_v4(),
                input_files: Vec::new(),
            };
            match crate::worker::replay_would_refuse(&mut conn, &req).await {
                Ok(None) => Ok(()),
                Ok(Some(r)) => Err(invalid_id(id, replay_refused_reason(&r))),
                Err(e) => Err(invalid_id(id, worker_error_reason(&e))),
            }
        }
    }
}

/// The restart and its audit for one execution, as a core error (what a bulk
/// apply reports). The caller has run [`restart_check`].
async fn restart_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    choice: SourceChoice,
) -> EgretResult<()> {
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    let target = restart_gate(st, ctx, id, &before, choice)
        .await
        .map_err(op_error_to_core)?;
    restart_write(st, ctx, id, choice, target, &before)
        .await
        .map(|_| ())
        .map_err(op_error_to_core)
}

/// The query of the bulk restart and replay routes: one source for the whole
/// batch, as the single routes' `source` and `revision`, plus Kestra's
/// `latestRevision` (the flow's current draft, as `source=current`).
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
pub struct BulkRerunQuery {
    /// `frozen` (the default), `current` or `version:N`.
    pub source: Option<String>,
    /// Kestra's spelling of `version:N`: an integer N ≥ 1. Not with `source`.
    pub revision: Option<String>,
    /// Kestra's `latestRevision`: `true` is `source=current`. Not with
    /// `source` or `revision`.
    #[serde(rename = "latestRevision")]
    pub latest_revision: Option<bool>,
}

/// The one source a bulk restart or replay runs every execution on.
fn bulk_source_choice(q: &BulkRerunQuery) -> std::result::Result<SourceChoice, Error> {
    let choice = if q.latest_revision == Some(true) {
        if q.source.is_some() || q.revision.is_some() {
            return Err(Error::InvalidInput(
                "invalid_source: pass `latestRevision`, `source` or `revision`, not several".into(),
            ));
        }
        SourceChoice::Current
    } else {
        source_choice(q.source.as_deref(), q.revision.as_deref()).map_err(op_error_to_core)?
    };
    Ok(choice)
}

async fn restart_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    choice: SourceChoice,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    Ok(bulk::bulk_apply(
        ids,
        |id| restart_check(st, ctx, id, choice),
        |id| restart_apply(st, ctx, id, choice),
    )
    .await?)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/restart/by-ids",
    summary = "Restart executions by IDs",
    tag = "workflow",
    params(WorkspacePath, BulkRerunQuery),
    request_body = BulkIds,
    responses(
        (status = 200, description = "Every listed execution was restarted, as the single route does (in place on its frozen source by default, else into a new execution of the chosen source).", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was restarted: `too_many` (more than 1000 ids), an invalid `source`/`revision`/`latestRevision`, or an `invalids` list naming every id that is missing, not yours to manage, a loop iteration, not `FAILED`/`PAUSED`, with nothing to restart, still running its `afterExecution:`, with pruned files, or that the chosen source cannot run.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Restart several executions, all or none (package 7f; Kestra `POST /restart/by-ids`).
async fn restart_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<BulkRerunQuery>,
    Json(body): Json<BulkIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    let choice = bulk_source_choice(&q)?;
    restart_bulk(&st, &ctx, body.ids, choice).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/restart/by-query",
    summary = "Restart executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery, BulkRerunQuery),
    responses(
        (status = 200, description = "Every matched execution was restarted.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was restarted: `too_many` (the filter matches more than 1000), an invalid source, or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Restart every execution a filter matches, all or none (package 7f).
async fn restart_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Query(r): Query<BulkRerunQuery>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let choice = bulk_source_choice(&r)?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    restart_bulk(&st, &ctx, ids, choice).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/task-runs/{task_run_id}/state",
    summary = "Set a task run's state",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
        ("task_run_id" = Uuid, Path, description = "Task run id"),
    ),
    request_body = StateChangeBody,
    responses(
        (status = 200, description = "The task run took the state (Kestra's mark-as): its outputs are kept, its ancestors are reopened and the execution runs on from `RESTARTED` (or ends `CANCELLED` for a `CANCELLED` target), with the label `system.restarted: true`. The body is the execution's detail afterwards.", body = ExecutionDto),
        (status = 400, description = "The body is not valid JSON, is not `{\"state\": ...}` with exactly one of `SUCCESS`, `WARNING`, `FAILED`, `CANCELLED` (upper case), or has another field (always 400, never 422); or the execution is a **loop iteration** (no code; the message names its loop root); or the flow runs `egret.sql` and the caller is not its creator (no code; the tasks run as the creator, as for a replay)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, or no task run of it with this id (one removed by a restart counts as none); or its flow is in the trash or was deleted (as for a replay)", body = egret_core::http::ErrorBody),
        (status = 409, description = "Nothing is written. The flow is disabled (no code, as for a replay). The worker then checks, in this order: loop iteration (the 400 above), `files_pruned`, `after_execution_running` (the execution has ended but its `afterExecution:` still runs), `not_restartable` (the execution has not ended, or ended `KILLED`; the message names its state), then the run itself: no such run (the 404 above), `state_unchanged` (the run is already in that state), `inside_working_directory` (the run is inside a `WorkingDirectory`; restart the execution instead).", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Set one task run's state (Kestra's mark-as).
///
/// The scoped read keeps a foreign execution, and a run that is not this
/// execution's, from reaching the worker. The worker decides the rest under
/// the execution's lock. The audit record's `from_state` is the RUN's state
/// before the change.
async fn set_task_run_state(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, task_run_id)): Path<(String, Uuid, Uuid)>,
    body: std::result::Result<Json<StateChangeBody>, axum::extract::rejection::JsonRejection>,
) -> std::result::Result<Json<ExecutionDto>, ExecOpError> {
    require_exec(&st, &ctx, id, WF_MANAGE).await?;
    let Json(body) = body.map_err(state_change_body_refusal)?;
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    let run = before
        .runs
        .iter()
        .find(|r| r.id == task_run_id)
        .ok_or_else(|| Error::NotFound("task run".into()))?;
    let from_state = run.state.clone();
    let target = body.state.run_state();
    rerun_gate(
        &st,
        ctx.workspace_id.0,
        ctx.principal.user_id.0,
        &before,
        &before.source,
    )
    .await?;
    match crate::worker::set_task_run_state(&st.db.pool, id, task_run_id, target).await? {
        Ok(()) => {}
        Err(r) => return Err(ExecOpError::from_state_change_refusal(id, r)),
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_execution:set_task_run_state",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({
            "from_state": from_state,
            "task_run_id": task_run_id,
            "to_state": target.wire(),
        }),
    ));
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/{id}/status",
    summary = "Change an execution's status",
    tag = "workflow",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Execution id"),
    ),
    request_body = StateChangeBody,
    responses(
        (status = 200, description = "The execution took the status (Kestra's change-state): the state is appended to its history and the execution settles on from it; no task run is touched and no label is added. The body is its detail afterwards.", body = ExecutionDto),
        (status = 400, description = "The body is not valid JSON, is not `{\"state\": ...}` with exactly one of `SUCCESS`, `WARNING`, `FAILED`, `CANCELLED` (upper case), or has another field (always 400, never 422); or the execution is a **loop iteration** (no code; the message names its loop root)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission, or the workflows module is disabled for this workspace. **workflow:read is not enough.**; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such execution in this workspace, indistinguishably from one that never existed", body = egret_core::http::ErrorBody),
        (status = 409, description = "Nothing is written. The worker checks, in this order: loop iteration (the 400 above), `not_restartable` (the execution has not ended, or ended `KILLED`; the message names its state), `after_execution_running` (the execution has ended but its `afterExecution:` still runs), `state_unchanged` (it is already in that state). `files_pruned` does not apply here: nothing runs again.", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Change a finished execution's status (Kestra's change-state).
async fn set_execution_status(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: std::result::Result<Json<StateChangeBody>, axum::extract::rejection::JsonRejection>,
) -> std::result::Result<Json<ExecutionDto>, ExecOpError> {
    require_exec(&st, &ctx, id, WF_MANAGE).await?;
    let Json(body) = body.map_err(state_change_body_refusal)?;
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    status_write(
        &st,
        &ctx,
        id,
        body.state.run_state(),
        &before.execution.state,
    )
    .await?;
    let detail = st.executions.get(ctx.workspace_id.0, id).await?;
    Ok(Json(ExecutionDto::new(
        detail,
        true,
        st.trigger_flags.worker_enabled,
    )))
}

/// The status change and its audit, with the single route's coded refusals.
async fn status_write(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    target: RunState,
    from_state: &str,
) -> std::result::Result<(), ExecOpError> {
    match crate::worker::set_execution_status(&st.db.pool, id, target).await? {
        Ok(()) => {}
        Err(r) => return Err(ExecOpError::from_state_change_refusal(id, r)),
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "workflow_execution:set_status",
        "workflow_execution",
        Some(id.to_string()),
        serde_json::json!({
            "from_state": from_state,
            "to_state": target.wire(),
        }),
    ));
    Ok(())
}

/// Bulk pre-flight of a status change for one id: read-only. Existence and
/// the `workflow:manage` gate, then the worker's own refusal rule
/// ([`worker::status_change_refusal`](crate::worker::status_change_refusal),
/// one function shared with the write). Fixed, safe reasons.
async fn status_check(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ws: Uuid,
    id: Uuid,
    target: RunState,
) -> std::result::Result<(), bulk::Invalid> {
    if let Err(e) = require_exec(st, ctx, id, WF_MANAGE).await {
        return Err(invalid_id(id, gate_reason(&ExecOpError::Core(e))));
    }
    let row: Option<(String, Option<Uuid>, bool)> = sqlx::query_as(
        "SELECT state, CASE WHEN loop_index IS NOT NULL THEN parent_execution_id END, \
                COALESCE(workflow.execution_is_idle(id), false) \
           FROM workflow.executions WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ws)
    .fetch_optional(&st.db.pool)
    .await
    .map_err(|_| invalid_id(id, "could not be checked"))?;
    let Some((state, loop_root, idle)) = row else {
        return Err(invalid_id(id, "not found"));
    };
    let current = crate::worker::from_wire(&state).unwrap_or(RunState::Created);
    use crate::worker::StateChangeRefused as R;
    match crate::worker::status_change_refusal(current, loop_root, idle, target) {
        None => Ok(()),
        Some(R::LoopIteration { .. }) => Err(invalid_id(id, "loop iteration")),
        Some(R::AfterExecutionRunning) => Err(invalid_id(id, "after-execution running")),
        Some(_) => Err(invalid_id(id, "illegal transition")),
    }
}

/// The status change and its audit for one execution, as a core error (what
/// a bulk apply reports). The caller has run [`status_check`].
async fn status_apply(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    target: RunState,
) -> EgretResult<()> {
    let before = st.executions.get(ctx.workspace_id.0, id).await?;
    status_write(st, ctx, id, target, &before.execution.state)
        .await
        .map_err(op_error_to_core)
}

async fn status_bulk(
    st: &WorkflowState,
    ctx: &egret_core::WorkspaceContext,
    ids: Vec<Uuid>,
    target: StateChangeTarget,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    let ws = ctx.workspace_id.0;
    let target = target.run_state();
    Ok(bulk::bulk_apply(
        ids,
        |id| status_check(st, ctx, ws, id, target),
        |id| status_apply(st, ctx, id, target),
    )
    .await?)
}

/// `POST …/executions/change-status/by-ids`' body.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkStatusByIds {
    /// At most 1000 execution ids.
    pub ids: Vec<Uuid>,
    /// The state every listed execution takes, as the single route's body.
    pub state: StateChangeTarget,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/change-status/by-ids",
    summary = "Change the status of executions by IDs",
    tag = "workflow",
    params(WorkspacePath),
    request_body = BulkStatusByIds,
    responses(
        (status = 200, description = "Every listed execution took the status.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (more than 1000 ids) or an `invalids` list naming every id that is missing, not yours to manage, a loop iteration, not ended (or KILLED), still running its afterExecution tasks, or already in that state.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Change the status of several finished executions, all or none (package 7f).
async fn change_status_executions_by_ids(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Json(body): Json<BulkStatusByIds>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, body.ids.len()).await?;
    status_bulk(&st, &ctx, body.ids, body.state).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/workflows/executions/change-status/by-query",
    summary = "Change the status of executions matching a filter",
    tag = "workflow",
    params(WorkspacePath, ExportExecutionsQuery),
    request_body = StateChangeBody,
    responses(
        (status = 200, description = "Every matched execution took the status.", body = bulk::BulkResponse),
        (status = 400, description = "Nothing was changed: `too_many` (the filter matches more than 1000) or an `invalids` list.", body = bulk::BulkErrorResponse),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:manage permission; the legacy workflow API is read-only (403 with code `legacy_workflows_read_only`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
/// Change the status of every execution a filter matches, all or none (package 7f).
async fn change_status_executions_by_query(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ExportExecutionsQuery>,
    Json(body): Json<StateChangeBody>,
) -> std::result::Result<Json<bulk::BulkResponse>, BulkRouteError> {
    bulk_gate(&st, &ctx, 0).await?;
    let filter = execution_filter(q)?;
    let ids = bulk::resolve_ids_by_query(&st.executions, ctx.workspace_id.0, &filter).await?;
    status_bulk(&st, &ctx, ids, body.state).await
}

/// One namespace of the workspace (W7d spec §3.1). egret has no namespace
/// table: a namespace exists while a flow that is not deleted, a live
/// namespace file or directory (even an empty one) or a live KV key is in
/// it, or while it is a parent by dots of one that is.
///
/// **The counts are this namespace's OWN**, never rolled up from its
/// children: `company` with one flow in `company.team` answers `flows: 0`.
///
/// Named `Workflow…` because the aggregated OpenAPI document already has a
/// `NamespaceDto` (the catalog's), and a second one of that name is dropped.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct WorkflowNamespaceDto {
    pub namespace: String,
    /// Flows in exactly this namespace that are not deleted.
    pub flows: i64,
    /// Live namespace files (a path whose latest revision is not deleted;
    /// several revisions of one path are one file; directories are not counted).
    pub files: i64,
    /// Live KV keys (the latest revision neither deleted nor expired).
    pub kv_keys: i64,
    /// False when the namespace is present only as a parent by dots of
    /// another (its counts are then all zero). True for a source, whose
    /// counts can all be zero when it holds only a live empty directory.
    pub own: bool,
}

impl From<crate::repo::NamespaceRow> for WorkflowNamespaceDto {
    fn from(r: crate::repo::NamespaceRow) -> Self {
        Self {
            namespace: r.namespace,
            flows: r.flows,
            files: r.files,
            kv_keys: r.kv_keys,
            own: r.own,
        }
    }
}

/// One namespace as its detail route answers it (W7d spec §4.5): the
/// listing's row ([`WorkflowNamespaceDto`]) and whether the caller may
/// manage it. The listing carries no `can_manage`; this is a type of its own
/// so that the client's type of each answer is exact.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct WorkflowNamespaceDetailDto {
    pub namespace: String,
    /// Flows in exactly this namespace that are not deleted.
    pub flows: i64,
    /// Live namespace files (directories are not counted).
    pub files: i64,
    /// Live KV keys (the latest revision neither deleted nor expired).
    pub kv_keys: i64,
    /// False when the namespace is present only as a parent by dots of
    /// another.
    pub own: bool,
    /// The caller holds `workflow:manage` in this workspace: the same PDP
    /// decision as the namespace file and KV write routes, which still check
    /// for themselves. The UI disables its writes when this is false.
    pub can_manage: bool,
}

#[derive(Debug, Deserialize)]
pub struct ListNamespacesQuery {
    pub prefix: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/namespaces",
    summary = "List namespaces",
    tag = "workflow",
    params(
        WorkspacePath,
        ("prefix" = Option<String>, Query, description = "Only this namespace and the ones beneath it, dot-anchored: `company` matches `company` and `company.team`, never `companyx`. Empty means no filter."),
    ),
    responses(
        (status = 200, description = "The workspace's namespaces, from flows that are not deleted, live namespace files and live KV keys, plus every parent by dots (`own: false`); a namespace holding only a live directory is listed (`own: true`, `files: 0`); sorted by namespace (byte order). Counts are each namespace's own, never its children's.", body = Vec<WorkflowNamespaceDto>),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn list_namespaces(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ListNamespacesQuery>,
) -> EgretResult<Json<Vec<WorkflowNamespaceDto>>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    let prefix = q.prefix.as_deref().filter(|p| !p.is_empty());
    let rows = st.repo.namespaces(ctx.workspace_id.0, prefix).await?;
    Ok(Json(
        rows.into_iter().map(WorkflowNamespaceDto::from).collect(),
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/namespaces/{namespace}",
    summary = "Get namespace",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "The namespace"),
    ),
    responses(
        (status = 200, description = "The namespace's own counts; `own: false` when it is only a parent by dots of another; `can_manage` whether the caller holds workflow:manage", body = WorkflowNamespaceDetailDto),
        (status = 400, description = "Not a valid namespace name (`^[a-z0-9][a-z0-9._-]*`, 1-150 characters)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 404, description = "Nothing lives in this namespace or beneath it in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn get_namespace(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace)): Path<(String, String)>,
) -> EgretResult<Json<WorkflowNamespaceDetailDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    // The flow grammar, not W9b's `check_namespace`: every namespace a flow
    // can have (an empty segment or a `_files` one included) must be
    // addressable here, since the listing shows it.
    if !crate::spec::validate::is_valid_namespace(&namespace) {
        return Err(Error::InvalidInput(format!(
            "namespace '{namespace}' must match ^[a-z0-9][a-z0-9._-]* and be 1-150 characters long"
        )));
    }
    let row = st
        .repo
        .namespace(ctx.workspace_id.0, &namespace)
        .await?
        .ok_or_else(|| Error::NotFound(format!("namespace '{namespace}'")))?;
    let can_manage = caller_may_manage(&st, &ctx).await?;
    Ok(Json(WorkflowNamespaceDetailDto {
        namespace: row.namespace,
        flows: row.flows,
        files: row.files,
        kv_keys: row.kv_keys,
        own: row.own,
        can_manage,
    }))
}

/// One flow of a namespace's dependencies graph (W7d spec §3.4).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct NamespaceDependencyNodeDto {
    /// The flow's id (the uuid every flow route takes); edges name it.
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
    /// The flow is switched off: its state is `disabled` or its YAML says
    /// `disabled: true`.
    pub disabled: bool,
    /// The flow is in the namespace or beneath it (dot-anchored); false for a
    /// flow elsewhere present only for an edge to or from one that is.
    pub in_namespace: bool,
    /// `Subflow` tasks whose `namespace` or `flowId` is an expression
    /// (`{{ }}`/`{% %}`): only an execution knows their target, so they draw
    /// no edge.
    pub dynamic_subflows: i64,
    /// The flow's saved draft does not parse: it is drawn so edges into it
    /// show, but its own edges are unknown.
    pub unparsable: bool,
}

/// What an edge of the dependencies graph means.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NamespaceDependencyKind {
    /// `source` calls `target` through a `Subflow` task with a literal
    /// target, anywhere in its task tree (`errors:` included).
    Subflow,
    /// `target` has a `Flow` trigger whose `dependsOn` names `source` (both
    /// `namespace` and `flowId`).
    FlowTrigger,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct NamespaceDependencyEdgeDto {
    pub source: Uuid,
    pub target: Uuid,
    pub kind: NamespaceDependencyKind,
}

/// A namespace's flow-to-flow graph, built from the flows' saved drafts.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct NamespaceDependenciesDto {
    /// The namespace's flows and its children's, then every flow elsewhere
    /// with a direct edge to or from one of them; by namespace, then flow id.
    pub nodes: Vec<NamespaceDependencyNodeDto>,
    /// Edges with at least one end in the namespace; one per (source,
    /// target, kind).
    pub edges: Vec<NamespaceDependencyEdgeDto>,
    /// Drafts in the WORKSPACE (not only this namespace) whose YAML does not
    /// parse. Each is still a node (`unparsable: true`) when it is in the
    /// namespace or an edge reaches it, but its own edges are unknown.
    pub unparsable: i64,
}

impl From<crate::namespaces::dependencies::Dependencies> for NamespaceDependenciesDto {
    fn from(d: crate::namespaces::dependencies::Dependencies) -> Self {
        use crate::namespaces::dependencies::EdgeKind;
        Self {
            nodes: d
                .nodes
                .into_iter()
                .map(|n| NamespaceDependencyNodeDto {
                    id: n.id,
                    namespace: n.namespace,
                    flow_id: n.flow_id,
                    disabled: n.disabled,
                    in_namespace: n.in_namespace,
                    dynamic_subflows: n.dynamic_subflows,
                    unparsable: n.unparsable,
                })
                .collect(),
            edges: d
                .edges
                .into_iter()
                .map(|e| NamespaceDependencyEdgeDto {
                    source: e.source,
                    target: e.target,
                    kind: match e.kind {
                        EdgeKind::Subflow => NamespaceDependencyKind::Subflow,
                        EdgeKind::FlowTrigger => NamespaceDependencyKind::FlowTrigger,
                    },
                })
                .collect(),
            unparsable: d.unparsable,
        }
    }
}

/// The `code` of the 422 a workspace over
/// [`crate::namespaces::dependencies::MAX_FLOWS`] flows answers.
pub const DEPENDENCIES_TOO_LARGE_CODE: &str = "dependencies_too_large";

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/workflows/namespaces/{namespace}/dependencies",
    summary = "Get a namespace's flow dependencies",
    tag = "workflow",
    params(
        WorkspacePath,
        ("namespace" = String, Path, description = "The namespace; its children (dot-anchored) are inside it"),
    ),
    responses(
        (status = 200, description = "The flow-to-flow graph of the namespace, built from every flow's saved draft: `subflow` edges from `Subflow` tasks with a literal target, `flow_trigger` edges from `Flow` triggers' `dependsOn` entries naming a flow. A namespace with no flows answers an empty graph.", body = NamespaceDependenciesDto),
        (status = 400, description = "Not a valid namespace name (`^[a-z0-9][a-z0-9._-]*`, 1-150 characters)", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing workflow:read permission, or the workflows module is disabled for this workspace", body = egret_core::http::ErrorBody),
        (status = 422, description = "The workspace has more than 2000 flows (not deleted), every one of which would be read (`code: dependencies_too_large`)", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn namespace_dependencies(
    State(st): State<WorkflowState>,
    WsContext(ctx): WsContext,
    Path((_ws, namespace)): Path<(String, String)>,
) -> std::result::Result<Json<NamespaceDependenciesDto>, DependenciesRouteError> {
    use crate::namespaces::dependencies::{build_blocking, MAX_FLOWS};
    egret_core::authz::require(&*st.pdp, &ctx, WF_READ).await?;
    if !crate::spec::validate::is_valid_namespace(&namespace) {
        return Err(Error::InvalidInput(format!(
            "namespace '{namespace}' must match ^[a-z0-9][a-z0-9._-]* and be 1-150 characters long"
        ))
        .into());
    }
    let drafts = st
        .repo
        .dependency_drafts(ctx.workspace_id.0, MAX_FLOWS as i64 + 1)
        .await?;
    if drafts.len() > MAX_FLOWS {
        return Err(DependenciesRouteError::TooManyFlows);
    }
    // Parsing up to MAX_FLOWS drafts is seconds of CPU: never on this worker.
    Ok(Json(build_blocking(namespace, drafts).await?.into()))
}

/// The error of the dependencies route: every [`egret_core::Error`], plus
/// the 422 `egret_core::Error` has no variant for.
#[derive(Debug)]
pub enum DependenciesRouteError {
    Core(Error),
    TooManyFlows,
}

impl From<Error> for DependenciesRouteError {
    fn from(e: Error) -> Self {
        DependenciesRouteError::Core(e)
    }
}

impl axum::response::IntoResponse for DependenciesRouteError {
    fn into_response(self) -> axum::response::Response {
        use crate::namespaces::dependencies::MAX_FLOWS;
        match self {
            DependenciesRouteError::Core(e) => e.into_response(),
            DependenciesRouteError::TooManyFlows => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(egret_core::http::ErrorBody {
                    error: format!(
                        "this workspace has more than {MAX_FLOWS} flows; the dependencies graph \
                         reads every flow's draft and is limited to {MAX_FLOWS}"
                    ),
                    code: Some(DEPENDENCIES_TOO_LARGE_CODE.to_string()),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

/// The Workflow management router. Mount under `/api` so the live paths are
/// `/api/ws/{workspace}/workflows/...` — see this module's doc comment for
/// the feature-gate convention that depends on it.
///
/// **Read-only (#1236):** the shipped app wraps this router with
/// [`crate::legacy_read_only::legacy_read_only_guard`] when it nests it under
/// `/api` (`egret-server::build_router`). A new production mount must apply
/// that guard too. The router itself stays unguarded so this crate's route
/// tests can keep driving handlers directly; the composed-router test in
/// `egret-server/tests/legacy_workflows_read_only_mount.rs` is what proves the
/// shipped mount carries the layer.
pub fn management_router() -> Router<WorkflowState> {
    Router::new()
        .route("/ws/{workspace}/workflows/schema", get(get_flow_schema))
        .route(
            "/ws/{workspace}/workflows/flows",
            get(list_flows).post(create_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/validate",
            post(validate_unsaved_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/validate/task",
            post(validate_flow_task),
        )
        .route(
            "/ws/{workspace}/workflows/flows/validate/trigger",
            post(validate_flow_trigger),
        )
        .route(
            "/ws/{workspace}/workflows/flows/export/by-query",
            get(export_flows_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/flows/export/by-ids",
            post(export_flows_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/flows/import",
            post(axum::handler::Handler::layer(
                import_flows,
                axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024),
            )),
        )
        .route(
            "/ws/{workspace}/workflows/flows/source",
            get(search_flow_sources),
        )
        .route(
            "/ws/{workspace}/workflows/flows/source/replace/preview",
            post(preview_flow_source_replace),
        )
        .route(
            "/ws/{workspace}/workflows/flows/source/replace",
            post(apply_flow_source_replace),
        )
        .route(
            "/ws/{workspace}/workflows/flows/source/replace/line",
            post(apply_flow_source_replace_line),
        )
        .route(
            "/ws/{workspace}/workflows/flows/enable/by-ids",
            post(enable_flows_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/flows/enable/by-query",
            post(enable_flows_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/flows/disable/by-ids",
            post(disable_flows_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/flows/disable/by-query",
            post(disable_flows_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/flows/delete/by-ids",
            post(delete_flows_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/flows/delete/by-query",
            post(delete_flows_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}",
            get(get_flow).put(update_flow).delete(delete_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/restore",
            post(restore_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/permanent",
            axum::routing::delete(purge_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/validate",
            post(validate_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/graph",
            post(graph_unsaved_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/graph",
            get(get_flow_graph),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/publish",
            post(publish_flow),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/executions",
            // The handler applies its own limit per content type -- 2 MiB for
            // JSON, `max_file_bytes` + 1 MiB for multipart (W9a spec §7.1) --
            // so the router's default is off here and only here.
            post(start_flow_execution).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/executions/validate",
            // axum's default body cap (2 MiB), as the JSON start's.
            post(validate_execution_inputs),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/versions",
            get(list_flow_versions),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/revisions",
            axum::routing::delete(delete_flow_revisions),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/triggers",
            get(crate::triggers::routes::list_flow_triggers),
        )
        .route(
            "/ws/{workspace}/workflows/triggers",
            get(crate::triggers::routes::list_triggers),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/disabled",
            put(crate::triggers::routes::set_trigger_disabled),
        )
        .route(
            "/ws/{workspace}/workflows/triggers/disabled",
            // The bulk body's own cap, as the KV bulk delete's.
            put(axum::handler::Handler::layer(
                crate::triggers::routes::set_triggers_disabled,
                axum::extract::DefaultBodyLimit::max(
                    crate::triggers::routes::MAX_BULK_TRIGGERS_BODY_BYTES,
                ),
            )),
        )
        // W7f: the backfill routes, each body under its own cap.
        .route(
            "/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/backfill",
            post(axum::handler::Handler::layer(
                crate::triggers::backfill_routes::create_trigger_backfill,
                axum::extract::DefaultBodyLimit::max(
                    crate::triggers::backfill_routes::MAX_BACKFILL_BODY_BYTES,
                ),
            ))
            .delete(crate::triggers::backfill_routes::delete_trigger_backfill),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/triggers/{trigger_id}/backfill/paused",
            put(axum::handler::Handler::layer(
                crate::triggers::backfill_routes::set_trigger_backfill_paused,
                axum::extract::DefaultBodyLimit::max(
                    crate::triggers::backfill_routes::MAX_BACKFILL_BODY_BYTES,
                ),
            )),
        )
        .route(
            "/ws/{workspace}/workflows/triggers/backfill/paused",
            put(axum::handler::Handler::layer(
                crate::triggers::backfill_routes::set_triggers_backfill_paused,
                axum::extract::DefaultBodyLimit::max(
                    crate::triggers::backfill_routes::MAX_BACKFILL_BODY_BYTES,
                ),
            )),
        )
        .route(
            "/ws/{workspace}/workflows/triggers/backfill/delete",
            post(axum::handler::Handler::layer(
                crate::triggers::backfill_routes::delete_triggers_backfill,
                axum::extract::DefaultBodyLimit::max(
                    crate::triggers::backfill_routes::MAX_BACKFILL_BODY_BYTES,
                ),
            )),
        )
        .route(
            "/ws/{workspace}/workflows/flows/{id}/versions/{version}",
            get(get_flow_version),
        )
        .route("/ws/{workspace}/workflows/executions", get(list_executions))
        .route(
            "/ws/{workspace}/workflows/executions/namespaces",
            get(list_execution_namespaces),
        )
        .route(
            "/ws/{workspace}/workflows/executions/namespaces/{namespace}/flows",
            get(list_execution_namespace_flows),
        )
        .route(
            "/ws/{workspace}/workflows/executions/namespaces/{namespace}/flows/{flowId}/average-duration",
            get(execution_average_duration),
        )
        .route(
            "/ws/{workspace}/workflows/executions/latest",
            post(latest_executions),
        )
        .route(
            "/ws/{workspace}/workflows/executions/export.csv",
            get(export_executions_csv),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}",
            get(get_execution).delete(delete_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/follow",
            get(follow_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/logs/follow",
            get(follow_execution_logs),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/eval",
            post(eval_execution_expression),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/task-runs/{task_run_id}/eval",
            post(eval_task_run_expression),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/graph",
            get(get_execution_graph),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/logs",
            get(get_execution_logs).delete(delete_execution_logs),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/logs/download",
            get(download_execution_logs),
        )
        .route(
            "/ws/{workspace}/workflows/metrics/executions/{execution}",
            get(list_execution_metrics),
        )
        .route(
            "/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}",
            get(list_flow_metric_names),
        )
        .route(
            "/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}/{task_id}",
            get(list_task_metric_names),
        )
        .route(
            "/ws/{workspace}/workflows/metrics/tasks/{namespace}/{flow}",
            get(list_tasks_with_metrics),
        )
        .route(
            "/ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{metric}",
            get(aggregate_flow_metric),
        )
        .route(
            "/ws/{workspace}/workflows/metrics/aggregates/{namespace}/{flow}/{task_id}/{metric}",
            get(aggregate_task_metric),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/file",
            get(crate::storage::routes::download_execution_file),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/file/metas",
            get(crate::storage::routes::execution_file_metas),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/file/preview",
            get(crate::storage::routes::preview_execution_file),
        )
        .route("/ws/{workspace}/workflows/namespaces", get(list_namespaces))
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}",
            get(get_namespace),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/dependencies",
            get(namespace_dependencies),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/files",
            get(crate::storage::nsfiles::routes::download_namespace_file)
                // The upload applies its own limit (`max_file_bytes` + 1 MiB,
                // W9a's multipart bound), so the router's default is off for
                // it, as for the start route.
                .post(crate::storage::nsfiles::routes::upload_namespace_file)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .put(crate::storage::nsfiles::routes::move_namespace_file)
                .delete(crate::storage::nsfiles::routes::delete_namespace_file),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/files/stats",
            get(crate::storage::nsfiles::routes::namespace_file_stats),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/files/revisions",
            get(crate::storage::nsfiles::routes::namespace_file_revisions),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/files/search",
            get(crate::storage::nsfiles::routes::search_namespace_files),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/files/export",
            get(crate::storage::nsfiles::routes::export_namespace_files),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/files/directory",
            get(crate::storage::nsfiles::routes::list_namespace_directory)
                .post(crate::storage::nsfiles::routes::create_namespace_directory),
        )
        // W9c Task 6: the KV API (spec §9). The static `/kv/inheritance`
        // is matched before `/kv/{key}`, so a key named `inheritance` is
        // written and deleted on it (its GET is the listing, as in Kestra).
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/kv",
            get(crate::storage::kv::routes::list_kv).delete(
                // The bulk body's own cap, refused with egret's text.
                axum::handler::Handler::layer(
                    crate::storage::kv::routes::delete_kv_values,
                    axum::extract::DefaultBodyLimit::max(
                        crate::storage::kv::routes::MAX_BULK_BODY_BYTES,
                    ),
                ),
            ),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/kv/inheritance",
            get(crate::storage::kv::routes::list_inherited_kv)
                .put(crate::storage::kv::routes::put_kv_inheritance_key)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .delete(crate::storage::kv::routes::delete_kv_inheritance_key),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/kv/{key}",
            get(crate::storage::kv::routes::get_kv_value)
                // The PUT applies its own limit (`max_read_bytes`), so the
                // router's default is off for it, as for the upload.
                .put(crate::storage::kv::routes::put_kv_value)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .delete(crate::storage::kv::routes::delete_kv_value),
        )
        .route(
            "/ws/{workspace}/workflows/namespaces/{namespace}/kv/{key}/revisions",
            get(crate::storage::kv::routes::kv_revisions),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/pause",
            post(pause_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/unqueue",
            post(unqueue_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/force-run",
            post(force_run_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/resume",
            // As the start route: the handler limits each content type itself.
            post(resume_execution).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/resume/validate",
            post(validate_resume_inputs).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/replay",
            // As the start route: the handler applies its own limit per
            // content type -- 2 MiB for JSON, `max_file_bytes` + 1 MiB for
            // multipart -- so the router's default is off here.
            post(replay_execution).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/kill",
            post(kill_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/restart",
            post(restart_execution),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/task-runs/{task_run_id}/state",
            post(set_task_run_state),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/status",
            post(set_execution_status),
        )
        .route(
            "/ws/{workspace}/workflows/executions/{id}/labels",
            post(set_execution_labels),
        )
        .route(
            "/ws/{workspace}/workflows/executions/change-status/by-ids",
            post(change_status_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/change-status/by-query",
            post(change_status_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/kill/by-ids",
            axum::routing::delete(kill_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/kill/by-query",
            axum::routing::delete(kill_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/by-ids",
            axum::routing::delete(delete_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/by-query",
            axum::routing::delete(delete_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/restart/by-ids",
            post(restart_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/restart/by-query",
            post(restart_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/replay/by-ids",
            post(replay_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/replay/by-query",
            post(replay_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/pause/by-ids",
            post(pause_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/pause/by-query",
            post(pause_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/unqueue/by-ids",
            post(unqueue_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/unqueue/by-query",
            post(unqueue_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/force-run/by-ids",
            post(force_run_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/force-run/by-query",
            post(force_run_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/resume/by-ids",
            post(resume_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/resume/by-query",
            post(resume_executions_by_query),
        )
        .route(
            "/ws/{workspace}/workflows/executions/labels/by-ids",
            post(labels_executions_by_ids),
        )
        .route(
            "/ws/{workspace}/workflows/executions/labels/by-query",
            post(labels_executions_by_query),
        )
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_flows,
        create_flow,
        get_flow,
        update_flow,
        delete_flow,
        restore_flow,
        purge_flow,
        validate_flow,
        validate_unsaved_flow,
        validate_flow_task,
        validate_flow_trigger,
        export_flows_by_query,
        export_flows_by_ids,
        search_flow_sources,
        preview_flow_source_replace,
        apply_flow_source_replace,
        apply_flow_source_replace_line,
        import_flows,
        enable_flows_by_ids,
        enable_flows_by_query,
        disable_flows_by_ids,
        disable_flows_by_query,
        delete_flows_by_ids,
        delete_flows_by_query,
        get_flow_schema,
        publish_flow,
        list_flow_versions,
        delete_flow_revisions,
        get_flow_version,
        get_flow_graph,
        graph_unsaved_flow,
        get_execution_graph,
        list_executions,
        list_execution_namespaces,
        list_execution_namespace_flows,
        execution_average_duration,
        latest_executions,
        export_executions_csv,
        get_execution,
        follow_execution,
        follow_execution_logs,
        eval_execution_expression,
        eval_task_run_expression,
        get_execution_logs,
        list_execution_metrics,
        list_flow_metric_names,
        list_task_metric_names,
        list_tasks_with_metrics,
        aggregate_flow_metric,
        aggregate_task_metric,
        delete_execution,
        set_execution_labels,
        labels_executions_by_ids,
        labels_executions_by_query,
        change_status_executions_by_ids,
        change_status_executions_by_query,
        kill_executions_by_ids,
        kill_executions_by_query,
        delete_executions_by_ids,
        delete_executions_by_query,
        restart_executions_by_ids,
        restart_executions_by_query,
        replay_executions_by_ids,
        replay_executions_by_query,
        pause_executions_by_ids,
        pause_executions_by_query,
        unqueue_executions_by_ids,
        unqueue_executions_by_query,
        force_run_executions_by_ids,
        force_run_executions_by_query,
        resume_executions_by_ids,
        resume_executions_by_query,
        download_execution_logs,
        delete_execution_logs,
        crate::storage::routes::download_execution_file,
        crate::storage::routes::execution_file_metas,
        crate::storage::routes::preview_execution_file,
        start_flow_execution,
        validate_execution_inputs,
        pause_execution,
        unqueue_execution,
        force_run_execution,
        resume_execution,
        validate_resume_inputs,
        replay_execution,
        kill_execution,
        restart_execution,
        set_task_run_state,
        set_execution_status,
        list_namespaces,
        get_namespace,
        namespace_dependencies,
        crate::triggers::routes::list_flow_triggers,
        crate::triggers::routes::list_triggers,
        crate::triggers::routes::set_trigger_disabled,
        crate::triggers::routes::set_triggers_disabled,
        crate::triggers::backfill_routes::create_trigger_backfill,
        crate::triggers::backfill_routes::set_trigger_backfill_paused,
        crate::triggers::backfill_routes::delete_trigger_backfill,
        crate::triggers::backfill_routes::set_triggers_backfill_paused,
        crate::triggers::backfill_routes::delete_triggers_backfill,
        crate::storage::nsfiles::routes::download_namespace_file,
        crate::storage::nsfiles::routes::namespace_file_stats,
        crate::storage::nsfiles::routes::namespace_file_revisions,
        crate::storage::nsfiles::routes::search_namespace_files,
        crate::storage::nsfiles::routes::export_namespace_files,
        crate::storage::nsfiles::routes::list_namespace_directory,
        crate::storage::nsfiles::routes::upload_namespace_file,
        crate::storage::nsfiles::routes::create_namespace_directory,
        crate::storage::nsfiles::routes::move_namespace_file,
        crate::storage::nsfiles::routes::delete_namespace_file,
        crate::storage::kv::routes::list_kv,
        crate::storage::kv::routes::list_inherited_kv,
        crate::storage::kv::routes::put_kv_inheritance_key,
        crate::storage::kv::routes::delete_kv_inheritance_key,
        crate::storage::kv::routes::get_kv_value,
        crate::storage::kv::routes::kv_revisions,
        crate::storage::kv::routes::put_kv_value,
        crate::storage::kv::routes::delete_kv_value,
        crate::storage::kv::routes::delete_kv_values,
    ),
    components(schemas(
        bulk::BulkResponse,
        bulk::BulkErrorResponse,
        ImportFlowsMultipart,
        ImportFlowsResponse,
        ImportedFlowDto,
        ImportFailedDto,
        bulk::Invalid,
        BulkLabelsByIds,
        SourceMatchOptions,
        SourceReplaceRequest,
        SourceReplaceLineRequest,
        SourceReplaceLineResponse,
        SourceReplaceSkipped,
        SourceReplaceUpdated,
        SourceReplacePreviewItem,
        SourceReplacePreviewResponse,
        SourceSearchResponse,
        SourceSearchResult,
        SourceMatch,
        BulkStatusByIds,
        BulkKillByIds,
        BulkIds,
        BulkResumeByIds,
        FindingDto,
        ValidationReportDto,
        FlowDto,
        FlowListItemDto,
        FlowVersionDto,
        CreateFlowRequest,
        UpdateFlowRequest,
        ValidateFlowRequest,
        ValidateFragmentDto,
        PublishFlowRequest,
        FlowGraphRequest,
        crate::graph::FlowGraph,
        crate::graph::ExecutionGraph,
        ExecutionListItemDto,
        LabelDto,
        TaskRunDto,
        ExecutionDto,
        ExecutionPageDto,
        AvgDurationDto,
        crate::eval::EvalResultDto,
        FlowFilterDto,
        LastExecutionDto,
        StartExecutionRequest,
        StartExecutionMultipart,
        ValidateInputsDto,
        InputValidationDto,
        InputErrorDto,
        LogLevel,
        LogLineDto,
        LogPageDto,
        MetricRowDto,
        MetricPageDto,
        DetailedErrorBody,
        WorkflowNamespaceDto,
        WorkflowNamespaceDetailDto,
        NamespaceDependenciesDto,
        NamespaceDependencyNodeDto,
        NamespaceDependencyEdgeDto,
        NamespaceDependencyKind,
        crate::triggers::routes::TriggerKindDto,
        crate::triggers::routes::ToggleRefusal,
        crate::triggers::routes::MissedTicksDto,
        crate::triggers::routes::ScheduleInfoDto,
        crate::triggers::routes::ConditionDto,
        crate::triggers::routes::WindowDto,
        crate::triggers::routes::DependsOnDto,
        crate::triggers::routes::FlowTriggerInfoDto,
        crate::triggers::routes::WebhookInfoDto,
        crate::triggers::routes::LastExecutionDto,
        crate::triggers::routes::BackfillDto,
        crate::triggers::routes::CannotBackfill,
        crate::triggers::routes::TriggerEntryDto,
        crate::triggers::routes::FlowTriggersDto,
        crate::triggers::routes::TriggerRowDto,
        crate::triggers::routes::TriggerPageDto,
        crate::triggers::routes::SetTriggerDisabledRequest,
        crate::triggers::routes::BulkTriggerRef,
        crate::triggers::routes::SetTriggersDisabledRequest,
        crate::triggers::routes::BulkResultDto,
        crate::triggers::routes::BulkResultsDto,
        crate::triggers::backfill_routes::CreateBackfillRequest,
        crate::triggers::backfill_routes::SetBackfillPausedRequest,
        crate::triggers::backfill_routes::SetBackfillsPausedRequest,
        crate::triggers::backfill_routes::DeleteBackfillsRequest,
        crate::storage::routes::FileMetasDto,
        crate::storage::routes::FilePreviewDto,
        crate::storage::nsfiles::routes::NsFileStatsDto,
        crate::storage::nsfiles::routes::NsFileRevisionDto,
        crate::storage::nsfiles::routes::NsFileUploadForm,
        crate::storage::kv::routes::KvEntryDto,
        crate::storage::kv::routes::KvInheritedDto,
        crate::storage::kv::routes::KvDetailDto,
        crate::storage::kv::routes::KvRevisionDto,
        crate::storage::kv::routes::KvKeysBody,
    )),
    tags((name = "workflow", description = "Flow drafts and published versions (W1)"))
)]
struct WorkflowApi;

/// This crate's OpenAPI document, merged into the aggregated one by
/// `egret-server`'s `openapi_doc()` beside every other seam's.
pub fn openapi() -> utoipa::openapi::OpenApi {
    use utoipa::OpenApi as _;
    WorkflowApi::openapi()
}

#[cfg(test)]
mod log_download_tests {
    use futures_util::StreamExt;

    /// A database error ends the download with an error item, then nothing:
    /// no truncation line, no further batch (plan S11). The pool is closed,
    /// so the first batch fails without a server.
    #[tokio::test]
    async fn a_database_error_ends_the_stream_with_an_error() {
        // Arrange
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .expect("a lazy pool");
        pool.close().await;
        let repo = super::LogRepo::new(pool);
        let filter = crate::logs::LogFilter {
            task_id: None,
            task_run_id: None,
            attempt: None,
            min_level: None,
        };

        // Act
        let items: Vec<_> =
            super::log_download(repo, uuid::Uuid::nil(), uuid::Uuid::nil(), filter, false)
                .collect()
                .await;

        // Assert
        assert_eq!(items.len(), 1, "one error item, then the end");
        assert!(items[0].is_err());
    }
}

/// `URIBuilder(uri).getQueryParams()` — split on `&`, then on the **first**
/// `=`, percent-decoding both halves and treating `+` as a space.
///
/// Written out rather than taken from `serde_urlencoded`, because that crate
/// deserialises into a map and a map cannot hold `?a=1&a=2`, which is the one
/// shape this function exists to preserve.
pub(crate) fn parse_query(raw: Option<&str>) -> Vec<(String, String)> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            // `?flag` with no `=` is a name with an empty value, which is what
            // `URIBuilder` produces for it too.
            None => (percent_decode(pair), String::new()),
        })
        .collect()
}

/// Percent-decoding with `+` as a space, lossy on invalid UTF-8.
///
/// Lossy rather than failing: a webhook must not 400 on a query string it can
/// still route, and the key itself never comes through here -- it is a path
/// segment axum has already decoded.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            // **Byte arithmetic, never string slicing.**
            //
            // Fix round 1, Important 4: this read `&s[i + 1..i + 3]`, which
            // PANICS when those offsets are not char boundaries -- `?a=%1é` was
            // enough, and it unwound the connection task on an anonymous public
            // endpoint. The doc immediately above promises "lossy rather than
            // failing"; slicing a `str` by byte offset cannot keep that promise,
            // so the two hex digits are decoded from the bytes directly.
            b'%' if i + 2 < bytes.len() => {
                match (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    (Some(hi), Some(lo)) => {
                        out.push(hi << 4 | lo);
                        i += 3;
                    }
                    // A malformed escape is a literal `%`, not an error.
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One hex digit, or `None`. Written out because `u8::from_str_radix` takes a
/// `&str`, and slicing one out of a `&[u8]` at an arbitrary offset panics.
#[must_use]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
