//! External assets (G2): declare, list and delete them per project, publish a partition of one
//! and read its publish history. See `docs/en/specs/2026-12-16-pipelines-external-assets-design.md`.

use axum::extract::rejection::JsonRejection;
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

use crate::change_api::{body_error, need_to};
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::external_asset_store::{
    name_is_valid, partition_key_is_valid, ExternalAssetRepo, DESCRIPTION_MAX, PARTITION_KEY_MAX,
};
use crate::routes::DbtState;
use crate::{
    AssetPublishOutcome, AssetPublished, DBT_ASSET_PUBLISH, DBT_MANAGE, DBT_READ, DBT_RUN_READ,
};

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
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtExternalAssetList>> {
    need_to(&st, &ctx, DBT_READ, "list external assets").await?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    let items = assets(&st).list(id).await?;
    Ok(Json(DbtExternalAssetList { items }))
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
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateExternalAssetRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtExternalAssetDto>)> {
    need_to(&st, &ctx, DBT_MANAGE, "declare external assets").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    if !name_is_valid(&req.name) {
        return Err(refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::ASSET_NAME_INVALID,
            "an external asset name is `ext.` and then lower case letters, digits, `_` and `.` (not starting with `.`), 131 characters at most",
            "name",
        ));
    }
    let description = req.description.unwrap_or_default();
    if description.chars().count() > DESCRIPTION_MAX {
        return Err(refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            "the description is 500 characters at most",
            "description",
        ));
    }
    let made = assets(&st)
        .create(id, &req.name, &description, ctx.principal.user_id.0)
        .await?
        .ok_or_else(|| {
            refuse(
                StatusCode::CONFLICT,
                codes::ASSET_EXISTS,
                "the project already has an external asset with this name",
                "name",
            )
        })?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.external_asset.create",
        "dbt_external_asset",
        Some(made.name.clone()),
        serde_json::json!({"project_id": id, "name": made.name}),
    ));
    Ok((StatusCode::CREATED, Json(made)))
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
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_MANAGE, "delete external assets").await?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    if !assets(&st).delete(id, &name).await? {
        return Err(unknown());
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.external_asset.delete",
        "dbt_external_asset",
        Some(name.clone()),
        serde_json::json!({"project_id": id, "name": name}),
    ));
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/assets/{name}/publish",
    summary = "Publish a partition of an external asset",
    description = "Records that the environment has this partition of the asset, then triggers the pipelines whose asset trigger it completes. A partition triggers each pipeline at most once, even if that run failed; a `condition:` trigger and a single `asset:` trigger follow the same once-per-partition dedupe. To run it again, use Rerun or Backfill for that partition. Republishing the same partition does not start downstream again; rerun or backfill the downstream pipeline to run it again. Idempotent per (environment, asset, partition): publishing again updates `published_at` and `published_by`, starts no pipeline again, and answers 202 as well. Send `{}` for an asset without partitions. If a listener fails after others started runs, the response still lists the runs that did start; the failure is logged. Needs `dbt:read` and `dbt:asset:publish` (`ws_admin` and `ws_editor` by default; a service account only by grant). The grant is workspace-wide: it covers every environment of every project, including production. Audited as `dbt.asset.publish`; the publication and its publisher are also in `GET .../partitions`.",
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
    Path((_ws, id, env, name)): Path<(String, Uuid, Uuid, String)>,
    body: Result<Json<DbtPublishAssetRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPublishAssetResponse>)> {
    need_to(&st, &ctx, DBT_ASSET_PUBLISH, "publish an external asset").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    // The project must be this workspace's, else 404 as if it did not exist.
    st.projects.get(ws, id).await?;
    let repo = assets(&st);
    if !repo.env_in_project(id, env).await? {
        return Err(egret_core::Error::NotFound("environment".into()).into());
    }
    if !name.starts_with("ext.") {
        return Err(refuse(
            StatusCode::CONFLICT,
            codes::ASSET_NOT_EXTERNAL,
            "only external assets (`ext.` first) are published through the API; a pipeline publishes the others",
            "name",
        ));
    }
    if !repo.exists(id, &name).await? {
        return Err(unknown());
    }
    let key = req.partition_key.unwrap_or_default();
    if !partition_key_is_valid(&key) {
        return Err(refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::PARTITION_KEY_INVALID,
            format!(
                "a partition key is {PARTITION_KEY_MAX} characters at most and has no control characters"
            ),
            "partition_key",
        ));
    }
    let by = ctx.principal.user_id.0;
    let Some(published_at) = repo.publish(env, id, &name, &key, by).await? else {
        return Err(unknown());
    };
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.asset.publish",
        "dbt_external_asset",
        Some(name.clone()),
        serde_json::json!({"project_id": id, "environment_id": env, "partition_key": key}),
    ));
    // The partition is stored; evaluating the asset triggers cannot undo that.
    let event = AssetPublished {
        project_id: id,
        environment_id: env,
        asset: name.clone(),
        partition_key: key.clone(),
        published_by: by,
    };
    let outcome = match st.asset_hook.get() {
        Some(hook) => hook.published(&event).await,
        None => AssetPublishOutcome::default(),
    };
    if let Some(why) = outcome.error {
        tracing::warn!(%env, asset = %name, partition = %key, error = %why, "dbt external asset: trigger evaluation failed after publish");
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(DbtPublishAssetResponse {
            asset: name,
            partition_key: key,
            published_at,
            started_runs: outcome.started_runs,
        }),
    ))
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
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env, name)): Path<(String, Uuid, Uuid, String)>,
    Query(q): Query<HistoryQuery>,
) -> DbtResult<Json<DbtAssetPartitionList>> {
    need_to(
        &st,
        &ctx,
        DBT_RUN_READ,
        "read the publish history of an asset",
    )
    .await?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    let repo = assets(&st);
    if !repo.env_in_project(id, env).await? {
        return Err(egret_core::Error::NotFound("environment".into()).into());
    }
    let limit = i64::from(q.limit.unwrap_or(50).clamp(1, 500));
    let items = repo.history(env, id, &name, limit).await?;
    Ok(Json(DbtAssetPartitionList { items }))
}

fn assets(st: &DbtState) -> ExternalAssetRepo {
    ExternalAssetRepo::new(st.projects.db())
}

fn refuse(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
    field: &str,
) -> DbtApiError {
    ApiError::Domain(DbtHttpError::design(
        status,
        code,
        message,
        serde_json::json!({"field": field}),
    ))
}

fn unknown() -> DbtApiError {
    ApiError::Domain(DbtHttpError::design(
        StatusCode::NOT_FOUND,
        codes::ASSET_UNKNOWN,
        "this project has no external asset with this name",
        serde_json::json!({"field": "name"}),
    ))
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
