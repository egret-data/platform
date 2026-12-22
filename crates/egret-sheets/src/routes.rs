//! HTTP routes for Egret Sheets (`/api/v1/ws/{ws}/sheets…`).
//!
//! Task B3 implements workbook CRUD, versions, trash and audit. Open, window, count,
//! summary, edge and refresh stay `501 not_implemented` until B4/B6.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::header::ETAG;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use egret_core::authz::{require, require_object, Decision, ObjectRef, Pdp, Resource, Subject};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::dto::*;
use crate::{audit, doc, settings, store};

const PERM_READ: &str = "sheet:read";
const PERM_WRITE: &str = "sheet:write";
const PERM_MANAGE: &str = "sheet:manage";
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
}

impl Default for SheetsApiState {
    fn default() -> Self {
        let db = egret_metastore::Db::connect_lazy("postgres://postgres@localhost/postgres")
            .expect("valid lazy postgres url");
        let (audit, _rx) = egret_audit::AuditSink::new(16);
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
            db,
        }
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
    VersionConflict { current_version: i64 },
    /// 409: permanent delete of a workbook that is not in the trash.
    NotTrashed,
    /// 503 `sheets_not_enabled`: the workspace has the `sheets` feature off.
    NotEnabled,
}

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

fn domain(e: SheetsHttpError) -> ApiError<SheetsHttpError> {
    ApiError::Domain(e)
}

impl IntoResponse for SheetsHttpError {
    fn into_response(self) -> Response {
        match self {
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
            Self::VersionConflict { current_version } => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "version conflict: the workbook changed since it was read".into(),
                    code: Some("version_conflict".into()),
                    details: Some(serde_json::json!({ "current_version": current_version })),
                }),
            )
                .into_response(),
            Self::NotTrashed => (
                StatusCode::CONFLICT,
                Json(ErrorBody {
                    error: "workbook is not in the trash; move it to trash first".into(),
                    code: Some("not_trashed".into()),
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

type SheetsResult<T> = Result<T, ApiError<SheetsHttpError>>;

fn not_implemented() -> ApiError<SheetsHttpError> {
    ApiError::Domain(SheetsHttpError::NotImplemented)
}

pub(crate) fn sheets_router() -> Router<SheetsApiState> {
    Router::new()
        .route(
            "/v1/ws/{workspace}/sheets",
            get(list_workbooks).post(create_workbook),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}",
            get(get_workbook)
                .put(update_workbook)
                .delete(delete_workbook),
        )
        .route(
            "/v1/ws/{workspace}/sheets/settings",
            get(get_settings).put(put_settings),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/duplicate",
            post(duplicate_workbook),
        )
        .route("/v1/ws/{workspace}/sheets/{id}/trash", post(trash_workbook))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/restore",
            post(restore_workbook),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/versions",
            get(list_versions),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/versions/{v}",
            get(get_version),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/versions/{v}/restore",
            post(restore_version),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/open",
            post(open_tab),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/window",
            post(read_window),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/window-build",
            delete(cancel_window_build),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/count",
            post(count_rows),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/summary",
            post(summarize_column),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/edge",
            post(find_edge),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/refresh",
            post(refresh_tab),
        )
}

/// The sheets surface as it is mounted: [`sheets_router`] behind the B7
/// workspace layer.
///
/// One layer, not a check per handler: it authenticates, refuses a workspace
/// with the `sheets` feature off (`503 sheets_not_enabled`, before any handler
/// runs) and publishes the workspace's settings to the handlers. A route added
/// to [`sheets_router`] is covered without touching it — the shape whose
/// absence the B7 mutations target.
///
/// State has to be applied here rather than by the caller: `middleware::from_fn`
/// runs with unit state, so a middleware that reads `State<SheetsApiState>` must
/// be built with `from_fn_with_state`, exactly as `ranger_router` does.
pub fn sheets_app<S>(state: SheetsApiState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    sheets_router()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            settings::feature_gate,
        ))
        .with_state(state)
}

#[derive(Deserialize)]
struct ListQuery {
    q: Option<String>,
    folder_id: Option<Uuid>,
    #[serde(default)]
    trash: bool,
}

fn etag(version: i64) -> HeaderValue {
    HeaderValue::from_str(&format!("\"{version}\"")).expect("digits and quotes are a valid header")
}

fn if_match(headers: &HeaderMap) -> SheetsResult<i64> {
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
    let s = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s);
    s.parse::<i64>().map_err(|_| bad())
}

fn read_json(body: Result<Json<Value>, JsonRejection>) -> SheetsResult<Value> {
    match body {
        Ok(Json(v)) => Ok(v),
        Err(e) => Err(domain(SheetsHttpError::Validation(ValidationError::new(
            "body",
            e.body_text(),
        )))),
    }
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

fn object_ref_for(ctx: &WorkspaceContext, wb: &Workbook) -> ObjectRef {
    ObjectRef {
        kind: "sheet".into(),
        id: wb.id,
        folder_id: wb.folder_id,
        workspace_id: ctx.workspace_id,
    }
}

async fn resolve(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> SheetsResult<(ObjectRef, Workbook)> {
    let wb = store::get(&st.db, ctx.workspace_id, id)
        .await?
        .ok_or_else(|| Error::NotFound("sheet".into()))?;
    let obj = object_ref_for(ctx, &wb);
    Ok((obj, wb))
}

async fn object_allowed(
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

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets",
    summary = "List workbooks",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("q" = Option<String>, Query, description = "Name search"),
        ("folder_id" = Option<Uuid>, Query, description = "Restrict to a folder"),
        ("trash" = Option<bool>, Query, description = "List the trash bin instead of live workbooks when true"),
    ),
    responses(
        (status = 200, description = "Workbooks the caller can read", body = WorkbookList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing sheet:read", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn list_workbooks(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Query(q): Query<ListQuery>,
) -> SheetsResult<Json<WorkbookList>> {
    let items = if reads_workspace(&st, &ctx).await? {
        store::list(
            &st.db,
            ctx.workspace_id,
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
        (status = 403, description = "Missing sheet:write", body = ErrorBody),
        (status = 404, description = "Folder not in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn create_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<Workbook>)> {
    require(&*st.pdp, &ctx, PERM_WRITE).await?;
    let raw = read_json(body)?;
    let name = required_name(&raw)?;
    let folder_id = parse_folder_id(&raw)?;
    let doc = parse_doc(&raw, &limits.doc_limits())?;
    if let Some(fid) = folder_id {
        check_folder(&st, &ctx, fid).await?;
    }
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
    Ok((StatusCode::CREATED, Json(wb)))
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
         headers(("ETag" = String, description = "Quoted current version, e.g. \"3\""))),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn get_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Response> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    Ok(([(ETAG, etag(wb.version))], Json(wb)).into_response())
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Update a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("If-Match" = String, Header, description = "Current workbook version, quoted or bare"),
    ),
    request_body = WorkbookUpdate,
    responses(
        (status = 200, description = "Saved as a new version", body = Workbook,
         headers(("ETag" = String, description = "Quoted new version"))),
        (status = 400, description = "Invalid name or workbook document", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 409, description = "Stale version (`version_conflict`)", body = ErrorBody),
        (status = 428, description = "If-Match is missing", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn update_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    Extension(limits): Extension<settings::SheetsSettings>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Response> {
    let (obj, _wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    let expected = if_match(&headers)?;
    let raw = read_json(body)?;
    let name = optional_name(&raw)?;
    let doc = parse_doc(&raw, &limits.doc_limits())?;
    let outcome = store::update(
        &st.db,
        ctx.workspace_id,
        id,
        ctx.principal.user_id,
        name.as_deref(),
        &doc,
        expected,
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
            Ok(([(ETAG, etag(wb.version))], Json(wb)).into_response())
        }
        store::UpdateOutcome::NotFound => Err(Error::NotFound("sheet".into()).into()),
        store::UpdateOutcome::VersionConflict { current_version } => {
            Err(domain(SheetsHttpError::VersionConflict { current_version }))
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
        (status = 400, description = "Invalid name", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook, or missing sheet:write", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn duplicate_workbook(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<WorkbookDuplicate>, JsonRejection>,
) -> SheetsResult<(StatusCode, Json<Workbook>)> {
    let (obj, source) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    require(&*st.pdp, &ctx, PERM_WRITE).await?;
    let body = body.map_err(|e| {
        domain(SheetsHttpError::Validation(ValidationError::new(
            "body",
            e.body_text(),
        )))
    })?;
    let name = validate_name(&body.0.name)?;
    let copy = store::duplicate(&st.db, ctx.workspace_id, ctx.principal.user_id, id, &name)
        .await?
        .ok_or_else(|| Error::NotFound("sheet".into()))?;
    audit::emit(
        &st.audit,
        &ctx,
        audit::DUPLICATE,
        copy.id,
        copy.version,
        json!({ "from": source.id }),
    );
    Ok((StatusCode::CREATED, Json(copy)))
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
async fn get_settings(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
) -> SheetsResult<Json<SheetsSettingsResponse>> {
    require(&*st.pdp, &ctx, PERM_READ).await?;
    let current = settings::load(&st.db, ctx.workspace_id).await?;
    Ok(Json(settings_response(&current)))
}

fn settings_response(s: &settings::SheetsSettings) -> SheetsSettingsResponse {
    SheetsSettingsResponse {
        max_tabs: s.max_tabs as u32,
        window_max_rows: s.window_max_rows,
        copy_max_cells: s.copy_max_cells,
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
        (status = 400, description = "Unknown field or value out of range; `details.field` names it", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not a workspace admin", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn put_settings(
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
async fn trash_workbook(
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
async fn restore_workbook(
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
async fn delete_workbook(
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
async fn list_versions(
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
async fn get_version(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, v)): Path<(String, Uuid, i64)>,
) -> SheetsResult<Json<VersionDetail>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj).await?;
    let doc = store::get_version(&st.db, ctx.workspace_id, wb.id, v)
        .await?
        .ok_or_else(|| Error::NotFound("version".into()))?;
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
    ),
    responses(
        (status = 200, description = "Restored as a new version labelled \"Restored from v{v}\"", body = Workbook),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or version", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn restore_version(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, v)): Path<(String, Uuid, i64)>,
) -> SheetsResult<Json<Workbook>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    match store::restore_version(&st.db, ctx.workspace_id, wb.id, ctx.principal.user_id, v).await? {
        store::RestoreOutcome::Restored(wb) => {
            audit::emit(
                &st.audit,
                &ctx,
                audit::VERSION_RESTORE,
                wb.id,
                wb.version,
                json!({ "restored_from": v }),
            );
            Ok(Json(wb))
        }
        store::RestoreOutcome::WorkbookNotFound => Err(Error::NotFound("sheet".into()).into()),
        store::RestoreOutcome::VersionNotFound => Err(Error::NotFound("version".into()).into()),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
    summary = "Open a workbook data tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 200, description = "Session pin, column metadata and data timestamp", body = OpenTabResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn open_tab(WsContext(_ctx): WsContext) -> SheetsResult<Json<OpenTabResponse>> {
    Err(not_implemented())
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn read_window(WsContext(_ctx): WsContext) -> SheetsResult<Json<WindowResponse>> {
    Err(not_implemented())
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
async fn cancel_window_build(WsContext(_ctx): WsContext) -> SheetsResult<StatusCode> {
    Err(not_implemented())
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn count_rows(WsContext(_ctx): WsContext) -> SheetsResult<Json<CountResponse>> {
    Err(not_implemented())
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
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn summarize_column(WsContext(_ctx): WsContext) -> SheetsResult<Json<SummaryResponse>> {
    Err(not_implemented())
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
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn find_edge(WsContext(_ctx): WsContext) -> SheetsResult<Json<EdgeResponse>> {
    Err(not_implemented())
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
async fn refresh_tab(WsContext(_ctx): WsContext) -> SheetsResult<Json<OpenTabResponse>> {
    Err(not_implemented())
}

/// OpenAPI fragment for `/api/v1/ws/{ws}/sheets…`.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_workbooks,
        get_settings,
        put_settings,
        create_workbook,
        get_workbook,
        update_workbook,
        duplicate_workbook,
        trash_workbook,
        restore_workbook,
        delete_workbook,
        list_versions,
        get_version,
        restore_version,
        open_tab,
        read_window,
        cancel_window_build,
        count_rows,
        summarize_column,
        find_edge,
        refresh_tab,
    ),
    components(schemas(
        WorkbookSummary,
        WorkbookList,
        SheetsSettingsResponse,
        SheetsSettingsUpdate,
        Workbook,
        WorkbookCreate,
        WorkbookUpdate,
        WorkbookDuplicate,
        VersionSummary,
        VersionsResponse,
        VersionDetail,
        WorkbookDoc,
        SheetTab,
        TabKind,
        TabSource,
        TabColumn,
        ColumnFormat,
        FrozenConfig,
        SortSpec,
        SortDir,
        FilterSpec,
        FilterOp,
        ColumnType,
        ColumnMeta,
        OpenTabResponse,
        WindowRequest,
        WindowResponse,
        WindowBuilding,
        CountRequest,
        CountResponse,
        SummaryRequest,
        SummaryRows,
        RowsRange,
        SummaryAll,
        SummaryResponse,
        EdgeRequest,
        EdgeDir,
        EdgeResponse,
        Cell,
        ErrorBody,
    )),
    tags((name = "sheets", description = "Egret Sheets: workbooks, data tabs, windows, summaries and version history")),
)]
pub struct SheetsApi;
