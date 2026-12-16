//! External assets (G2): declare, list and delete them per project, publish a partition of one
//! and read its publish history. See `docs/en/specs/2026-12-16-pipelines-external-assets-design.md`.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::DBT_ASSET_PUBLISH;

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/external-assets",
    summary = "List the external assets of a project",
    description = "Assets declared in the project that no pipeline step produces. `last_published_at` is the newest publication in any environment. Needs `dbt:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtExternalAssetList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found (also a project of another workspace)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_external_assets(
    State(_st): State<DbtState>,
    WsContext(_ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtExternalAssetList>> {
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/external-assets",
    summary = "Declare an external asset",
    description = "Declare the asset before anything publishes it or a pipeline waits for it. The name must start with `ext.` (`asset_name_invalid`). Needs `dbt:manage`. Audited as `dbt.external_asset.create`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCreateExternalAssetRequest,
    responses(
        (status = 201, description = "Created", body = DbtExternalAssetDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found (also a project of another workspace)", body = ErrorBody),
        (status = 409, description = "`asset_exists`", body = ErrorBody),
        (status = 422, description = "`asset_name_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_external_asset(
    State(_st): State<DbtState>,
    WsContext(_ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    Json(_body): Json<DbtCreateExternalAssetRequest>,
) -> DbtResult<(StatusCode, Json<DbtExternalAssetDto>)> {
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/external-assets/{name}",
    summary = "Delete an external asset",
    description = "Removes the declaration and the partitions published for it in every environment of the project. A pipeline that still names it fails `validate` with `asset_unknown` at its next release. Needs `dbt:manage`. Audited as `dbt.external_asset.delete`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Asset name, `ext.` first"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or asset not found (`asset_unknown`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_external_asset(
    State(_st): State<DbtState>,
    WsContext(_ctx): WsContext,
    Path((_ws, _id, _name)): Path<(String, Uuid, String)>,
) -> DbtResult<StatusCode> {
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/assets/{name}/publish",
    summary = "Publish a partition of an external asset",
    description = "Records that the environment has this partition of the asset, then starts the pipelines whose asset trigger it completes. Idempotent per (environment, asset, partition): publishing again updates `published_at` and `published_by`, starts nothing, and answers 202 as well. Send `{}` for an asset without partitions. Needs `dbt:read` and `dbt:asset:publish` (`ws_admin` and `ws_editor` by default; a service account only by grant). Not audited per call: the publication itself is the record (`GET .../partitions`).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
        ("name" = String, Path, description = "Asset name, `ext.` first"),
    ),
    request_body = DbtPublishAssetRequest,
    responses(
        (status = 202, description = "Accepted", body = DbtPublishAssetResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:asset:publish, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found (also another workspace's), or the asset is not declared (`asset_unknown`)", body = ErrorBody),
        (status = 409, description = "`asset_not_external`: the name has no `ext.` prefix, so a pipeline publishes it", body = ErrorBody),
        (status = 422, description = "`partition_key_invalid`: over 200 characters or a control character", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn publish_external_asset(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _env, _name)): Path<(String, Uuid, Uuid, String)>,
    Json(_body): Json<DbtPublishAssetRequest>,
) -> DbtResult<(StatusCode, Json<DbtPublishAssetResponse>)> {
    need_to(&st, &ctx, DBT_ASSET_PUBLISH, "publish an external asset").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

/// `GET .../partitions` query.
#[derive(serde::Deserialize)]
struct HistoryQuery {
    limit: Option<u32>,
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/assets/{name}/partitions",
    summary = "Publish history of an asset",
    description = "The partitions of the asset the environment has, newest publication first; a republish updates its partition's entry. Works for an external asset and for one a pipeline publishes. Needs `dbt:read` and `dbt:run:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
        ("name" = String, Path, description = "Asset name"),
        ("limit" = Option<u32>, Query, description = "1 to 500 (default 50)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtAssetPartitionList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found (also another workspace's)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn asset_partitions(
    State(_st): State<DbtState>,
    WsContext(_ctx): WsContext,
    Path((_ws, _id, _env, _name)): Path<(String, Uuid, Uuid, String)>,
    Query(q): Query<HistoryQuery>,
) -> DbtResult<Json<DbtAssetPartitionList>> {
    let _ = q.limit; // Task 3
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

pub fn external_asset_router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/projects/{id}/external-assets",
            get(list_external_assets).post(create_external_asset),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/external-assets/{name}",
            delete(delete_external_asset),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/environments/{env}/assets/{name}/publish",
            post(publish_external_asset),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/environments/{env}/assets/{name}/partitions",
            get(asset_partitions),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_external_assets,
        create_external_asset,
        delete_external_asset,
        publish_external_asset,
        asset_partitions,
    ),
    components(schemas(
        DbtExternalAssetDto,
        DbtExternalAssetList,
        DbtCreateExternalAssetRequest,
        DbtPublishAssetRequest,
        DbtPublishAssetResponse,
        DbtAssetPartitionDto,
        DbtAssetPartitionList,
        DbtConditionStatus,
    ))
)]
pub(crate) struct ExternalAssetApi;
