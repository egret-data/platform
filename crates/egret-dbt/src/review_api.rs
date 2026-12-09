//! P4.3 review, merge gate, diff views, policy and host identities (contract stage): every route
//! authorises, then answers 501 `not_implemented`. The shapes are final; see
//! `egret-dbt-api::review` and `drafts/p4.3-api-contract.md`.

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{
    DBT_CR_READ, DBT_GATE_FLOOR, DBT_GATE_OVERRIDE, DBT_MERGE, DBT_POLICY_MANAGE, DBT_REVIEW,
};

/// `?path=` of `GET .../diff`.
#[derive(serde::Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // read when the handler lands
pub struct DbtCrDiffQuery {
    /// Path of the file, as listed by `/files`.
    pub path: String,
}

pub fn review_router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews",
            get(list_reviews).post(submit_review),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews/{review}/dismiss",
            post(dismiss_review),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/classification",
            post(raise_classification),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/gate",
            get(get_gate),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/merge",
            post(merge_change_request),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/files",
            get(list_cr_files),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/diff",
            get(get_cr_diff),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/manifest-diff",
            get(get_manifest_diff),
        )
        .route("/ws/{workspace}/dbt/projects/{id}/policy", get(get_policy))
        .route(
            "/ws/{workspace}/dbt/projects/{id}/policy/reload",
            post(reload_policy),
        )
        .route(
            "/ws/{workspace}/dbt/policy-floor",
            get(get_policy_floor).put(put_policy_floor),
        )
        .route(
            "/ws/{workspace}/dbt/host-identities",
            get(list_host_identities).put(put_host_identity),
        )
        .route(
            "/ws/{workspace}/dbt/host-identities/{login}",
            delete(delete_host_identity),
        )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews",
    summary = "List reviews of a change request",
    description = "Newest first. Stale and dismissed reviews are included, with `not_counted_reason`, so the UI can say why a review does not count toward the gate.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrReviewList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_reviews(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtCrReviewList>> {
    need_to(&st, &ctx, DBT_CR_READ, "read reviews").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews",
    summary = "Approve, request changes or comment",
    description = "`head_sha` is required and must be the current head: 409 `review_head_changed` otherwise. `request_changes` needs a `body`. The author cannot approve or request changes on their own change request (403 `self_review`). A new review by the same person on the same head replaces the old one. 409 `change_request_not_open` once merged or closed.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    request_body = DbtSubmitReviewRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrReview),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:review, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found", body = ErrorBody),
        (status = 409, description = "`review_head_changed` or `change_request_not_open`", body = ErrorBody),
        (status = 400, description = "`validation`: missing body for request_changes", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn submit_review(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
    _body: Result<Json<DbtSubmitReviewRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrReview>> {
    need_to(&st, &ctx, DBT_REVIEW, "review change requests").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews/{review}/dismiss",
    summary = "Dismiss a review",
    description = "`reason` is required. The review's author can withdraw their own; dismissing someone else's needs `dbt:policy:manage`. The review stays in the history. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
        ("review" = Uuid, Path, description = "Review id"),
    ),
    request_body = DbtDismissReviewRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrReview),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:review (and dbt:policy:manage for another person's review), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request or review not found (`review_not_found`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn dismiss_review(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n, _review)): Path<(String, Uuid, i32, Uuid)>,
    _body: Result<Json<DbtDismissReviewRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrReview>> {
    need_to(&st, &ctx, DBT_REVIEW, "dismiss a review").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/classification",
    summary = "Raise the class of a change request",
    description = "Only `model_extending` is accepted: a class is raised, never lowered (422 `classification_downgrade`). Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    request_body = DbtRaiseClassificationRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrClassification),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:review or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found", body = ErrorBody),
        (status = 422, description = "`classification_downgrade`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn raise_classification(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
    _body: Result<Json<DbtRaiseClassificationRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrClassification>> {
    need_to(&st, &ctx, DBT_REVIEW, "raise the class of a change request").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/gate",
    summary = "Merge gate of a change request",
    description = "One answer to why the change request cannot be merged yet and what to do. Evaluated from the database only: it writes nothing and does not call the git host.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtMergeGate),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_gate(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtMergeGate>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the merge gate").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/merge",
    summary = "Merge a change request",
    description = "Needs the gate satisfied at `head_sha`, or a valid `override`. 409 `merge_head_changed`, `gate_not_satisfied` (the body carries the gate), `merge_conflict`, `merge_blocked_by_host`, `merge_in_progress`, `change_request_not_open`; 422 `merge_method_not_allowed`; 403 `override_disabled` or `self_override`; 400 `override_reason_required`. Audited, with a snapshot of the gate.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    request_body = DbtMergeRequest,
    responses(
        (status = 200, description = "OK", body = DbtMergeResult),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:merge (or `override_disabled` / `self_override`), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found", body = ErrorBody),
        (status = 409, description = "`gate_not_satisfied` (body has the gate), `merge_head_changed`, `merge_conflict`, `merge_blocked_by_host`, `merge_in_progress` or `change_request_not_open`", body = DbtMergeErrorBody),
        (status = 422, description = "`merge_method_not_allowed`", body = ErrorBody),
        (status = 400, description = "`override_reason_required`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn merge_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtMergeRequest>, JsonRejection>,
) -> DbtResult<Json<DbtMergeResult>> {
    need_to(&st, &ctx, DBT_MERGE, "merge change requests").await?;
    // An override is a second, platform-level right on top of `dbt:merge`.
    if matches!(&body, Ok(Json(req)) if req.r#override.is_some()) {
        need_to(&st, &ctx, DBT_GATE_OVERRIDE, "override the merge gate").await?;
    }
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/files",
    summary = "Files changed by a change request",
    description = "From the host, cached by head. At most 3000 files; beyond that `truncated` is true.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrFiles),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_cr_files(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtCrFiles>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the changed files").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/diff",
    summary = "Unified diff of one file",
    description = "At most 256 KiB per file; a binary or larger file answers `too_large` with a link to the host. 404 `file_not_in_diff` when the path is not part of the change request.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
        DbtCrDiffQuery,
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrDiff),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found, or `file_not_in_diff`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_cr_diff(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
    _q: Result<Query<DbtCrDiffQuery>, QueryRejection>,
) -> DbtResult<Json<DbtCrDiff>> {
    need_to(&st, &ctx, DBT_CR_READ, "read a file diff").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/manifest-diff",
    summary = "dbt-level diff of a change request",
    description = "Per model: columns added, removed or changed, materialization, grain, unique key, access, contract and checksum. Uses the same manifest parse as the plan; 404 `plan_not_ready` until the impact check has run.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number (the pull request number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtManifestDiff),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Change request not found, or `plan_not_ready`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_manifest_diff(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtManifestDiff>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the manifest diff").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/policy",
    summary = "Effective review and merge policy of a project",
    description = "The project's `egret.yml` as read from the base branch, combined with the workspace floor (the floor wins). An invalid `egret.yml` never loosens the policy: the last valid one stays and `errors` says what is wrong.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPolicyDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_policy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtPolicyDto>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the project policy").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/policy/reload",
    summary = "Reload `egret.yml` from the default branch",
    description = "Also runs by itself on a push to the default branch. 422 `policy_invalid` or `policy_below_floor` when the file is not usable; the previous policy stays in force. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPolicyDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 422, description = "`policy_invalid` or `policy_below_floor`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn reload_policy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtPolicyDto>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "reload the project policy").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/policy-floor",
    summary = "Workspace floor of the review and merge policy",
    description = "",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = DbtPolicyFloor),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_policy_floor(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtPolicyFloor>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the workspace policy floor").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/policy-floor",
    summary = "Set the workspace floor",
    description = "Applies at once to every project of the workspace, never to a change request that is already merged. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtPolicyFloor,
    responses(
        (status = 200, description = "OK", body = DbtPolicyFloor),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:gate:floor, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`validation`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn put_policy_floor(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    _body: Result<Json<DbtPolicyFloor>, JsonRejection>,
) -> DbtResult<Json<DbtPolicyFloor>> {
    need_to(&st, &ctx, DBT_GATE_FLOOR, "set the workspace policy floor").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/host-identities",
    summary = "Host logins mapped to egret users",
    description = "Reviews from a login that is not listed here do not count toward the gate.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = DbtHostIdentityList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_host_identities(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtHostIdentityList>> {
    need_to(&st, &ctx, DBT_CR_READ, "read host identities").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/host-identities",
    summary = "Map a host login to an egret user",
    description = "An admin confirms that the host login belongs to the user; self-declared mappings are not accepted. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtPutHostIdentityRequest,
    responses(
        (status = 200, description = "OK", body = DbtHostIdentity),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "User not found", body = ErrorBody),
        (status = 400, description = "`validation`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn put_host_identity(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    _body: Result<Json<DbtPutHostIdentityRequest>, JsonRejection>,
) -> DbtResult<Json<DbtHostIdentity>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "map a host login to a user").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/host-identities/{login}",
    summary = "Remove a host login mapping",
    description = "Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("login" = String, Path, description = "Host login"),
    ),
    responses(
        (status = 200, description = "Removed"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Mapping not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn delete_host_identity(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _login)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "remove a host identity").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_reviews,
        submit_review,
        dismiss_review,
        raise_classification,
        get_gate,
        merge_change_request,
        list_cr_files,
        get_cr_diff,
        get_manifest_diff,
        get_policy,
        reload_policy,
        get_policy_floor,
        put_policy_floor,
        list_host_identities,
        put_host_identity,
        delete_host_identity,
    ),
    components(schemas(
        DbtReviewVerdict,
        DbtReviewState,
        DbtReviewSource,
        DbtReviewNotCounted,
        DbtReviewer,
        DbtCrReview,
        DbtCrReviewList,
        DbtSubmitReviewRequest,
        DbtDismissReviewRequest,
        DbtChangeClass,
        DbtCrClassification,
        DbtRaiseClassificationRequest,
        DbtRequirementStatus,
        DbtGateActionKind,
        DbtGateAction,
        DbtGateFix,
        DbtGateWaitingOn,
        DbtGateCheckEvidence,
        DbtGateEvidence,
        DbtGateRequirement,
        DbtMergeMethod,
        DbtPolicySource,
        DbtGatePolicy,
        DbtGateMethods,
        DbtGateViewer,
        DbtGateNextStep,
        DbtMergeGate,
        DbtMergeOverride,
        DbtMergeRequest,
        DbtMergeResult,
        DbtFileChangeStatus,
        DbtCrFileKind,
        DbtCrFile,
        DbtCrFiles,
        DbtCrDiff,
        DbtValueChange,
        DbtManifestModelDiff,
        DbtManifestDiff,
        DbtModelExtendingPolicy,
        DbtReviewPolicy,
        DbtMergePolicy,
        DbtChecksPolicy,
        DbtOwnerRule,
        DbtDesignGatePolicy,
        DbtProjectPolicyDoc,
        DbtPolicyFloor,
        DbtPolicyError,
        DbtPolicyDto,
        DbtHostIdentity,
        DbtHostIdentityList,
        DbtPutHostIdentityRequest,
        DbtMergeErrorBody,
    ))
)]
pub struct ReviewApi;
