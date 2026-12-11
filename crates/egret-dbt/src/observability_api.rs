//! P4.5 Health, Catalog, freshness and data diff (contract stage): every route authorises, then
//! answers 501 `not_implemented`. History, Health, Catalog, freshness and data diff land in the
//! following PRs; the shapes here are final. See `egret-dbt-api::observability` and
//! `drafts/p4.5-api-contract.md`.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::change_api::{body_error, need_to};
use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_DEVELOP, DBT_JOB_RUN, DBT_READ, DBT_RUN_READ};

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/health/summary",
    summary = "Health cards for the dbt Home",
    description = "Pipelines, tests, freshness and build time over every project the caller can read, for one environment kind and one day. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("env_kind" = Option<String>, Query, description = "`production` (default) or `staging`"),
        ("day" = Option<NaiveDate>, Query, description = "`YYYY-MM-DD` in the workspace time zone; default today"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtHealthSummary),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 422, description = "`day_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn health_summary(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtHealthSummary>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read dbt health").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/health",
    summary = "Health of a project in an environment",
    description = "Failures, freshness, partitions and the slowest models of one day. An environment with no release answers 200 with empty lists. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Option<Uuid>, Query, description = "Environment id; default the production environment"),
        ("day" = Option<NaiveDate>, Query, description = "`YYYY-MM-DD` in the workspace time zone; default today"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtProjectHealth),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 422, description = "`day_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn project_health(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtProjectHealth>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read dbt health").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/health/failures",
    summary = "Failing nodes of a day",
    description = "Every failing build, test failure and test warning of the day, one keyset page. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Option<Uuid>, Query, description = "Environment id; default the production environment"),
        ("day" = Option<NaiveDate>, Query, description = "`YYYY-MM-DD` in the workspace time zone; default today"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtHealthFailurePage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 422, description = "`day_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn health_failures(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtHealthFailurePage>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read dbt failures").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/catalog",
    summary = "List the nodes of the catalog",
    description = "Nodes of the release pinned in `env`, with their health. Keyset order is `(name, unique_id)`. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("q" = Option<String>, Query, description = "Name contains"),
        ("type" = Option<Vec<DbtResourceType>>, Query, description = "Repeat"),
        ("status" = Option<Vec<DbtNodeHealth>>, Query, description = "Repeat"),
        ("owner" = Option<String>, Query, description = "Owner text equals"),
        ("layer" = Option<String>, Query, description = "First folder under `models/`"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 50)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCatalogPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 409, description = "`manifest_unavailable`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_catalog(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtCatalogPage>> {
    need_to(&st, &ctx, DBT_READ, "read the dbt catalog").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}",
    summary = "One node of the catalog",
    description = "Metadata and current state. `{node}` is the dbt `unique_id`, URL-encoded. A node outside the release but with history answers 200 with `in_release=false`. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("node" = String, Path, description = "dbt `unique_id`, URL-encoded"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("release" = Option<Uuid>, Query, description = "Look at this release instead of the pinned one"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCatalogNode),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`node_not_found`", body = ErrorBody),
        (status = 409, description = "`manifest_unavailable`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_catalog_node(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _node)): Path<(String, Uuid, String)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtCatalogNode>> {
    need_to(&st, &ctx, DBT_READ, "read the dbt catalog").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}/history",
    summary = "Runs and cost of a node",
    description = "Per-day points for the Cost chart (cost is build time) and the runs of the node, newest first. History is kept 180 days. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("node" = String, Path, description = "dbt `unique_id`, URL-encoded"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("days" = Option<u32>, Query, description = "1 to 180 (default 30)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtNodeHistory),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 404, description = "`node_not_found`", body = ErrorBody),
        (status = 422, description = "`days_out_of_range`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_catalog_node_history(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _node)): Path<(String, Uuid, String)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtNodeHistory>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read the history of a dbt node").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}/tests",
    summary = "Tests of a node",
    description = "The tests attached to the node with their last result and history. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("node" = String, Path, description = "dbt `unique_id`, URL-encoded"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("days" = Option<u32>, Query, description = "1 to 180 (default 30)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtNodeTests),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`node_not_found`", body = ErrorBody),
        (status = 422, description = "`days_out_of_range`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_catalog_node_tests(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _node)): Path<(String, Uuid, String)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtNodeTests>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read the tests of a dbt node").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}/freshness",
    summary = "Freshness of a node",
    description = "The current freshness and the lag over the last `days`. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("node" = String, Path, description = "dbt `unique_id`, URL-encoded"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("days" = Option<u32>, Query, description = "1 to 180 (default 7)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtNodeFreshness),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`node_not_found`", body = ErrorBody),
        (status = 422, description = "`days_out_of_range`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_catalog_node_freshness(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _node)): Path<(String, Uuid, String)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtNodeFreshness>> {
    need_to(&st, &ctx, DBT_READ, "read the freshness of a dbt node").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/catalog/lineage",
    summary = "Lineage of a release around a node",
    description = "Same shape as the session lineage, taken from the release pinned in `env`, with the health of each node. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("node" = String, Query, description = "dbt `unique_id`"),
        ("up" = Option<u32>, Query, description = "Levels upstream (default 2)"),
        ("down" = Option<u32>, Query, description = "Levels downstream (default 2)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCatalogLineage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`node_not_found`", body = ErrorBody),
        (status = 409, description = "`manifest_unavailable`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn catalog_lineage(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtCatalogLineage>> {
    need_to(&st, &ctx, DBT_READ, "read dbt lineage").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/freshness",
    summary = "Freshness of every source and model with a policy",
    description = "Not-fresh first. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("status" = Option<Vec<DbtFreshnessStatus>>, Query, description = "Repeat"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtFreshnessPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_freshness(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtFreshnessPage>> {
    need_to(&st, &ctx, DBT_READ, "read dbt freshness").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/freshness/check",
    summary = "Check freshness now",
    description = "Starts a run of `kind=freshness` in the environment; it shows in Runs and takes a workspace slot, not a pool. Audited as `dbt_freshness:check`. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtFreshnessCheckRequest,
    responses(
        (status = 202, description = "Accepted", body = DbtFreshnessCheckResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:job:run, and a place in the environment access list, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Environment not found", body = ErrorBody),
        (status = 409, description = "`freshness_not_configured`, `freshness_check_running` or `not_pinned`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn check_freshness(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtFreshnessCheckRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtFreshnessCheckResponse>)> {
    need_to(&st, &ctx, DBT_JOB_RUN, "check freshness").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/freshness/snippet",
    summary = "YAML snippet for a freshness rule",
    description = "Returns where and what to write so Studio can insert it. Writes no file. P4.5 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtFreshnessSnippetRequest,
    responses(
        (status = 200, description = "OK", body = DbtFreshnessSnippet),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`node_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn freshness_snippet(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    body: Result<Json<DbtFreshnessSnippetRequest>, JsonRejection>,
) -> DbtResult<Json<DbtFreshnessSnippet>> {
    need_to(&st, &ctx, DBT_DEVELOP, "write a freshness rule").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/data-diff",
    summary = "Data diff of a change request",
    description = "Counts only, never values. The latest CI run on the head, or `run`. A column that is masked for the caller answers `null` with `masked: true`; a model with a row filter answers its row counts and schema only.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Change request number"),
        ("run" = Option<Uuid>, Query, description = "CI run id; default the latest on the head"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDataDiff),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found` or `data_diff_not_found`", body = ErrorBody),
        (status = 409, description = "`data_diff_running`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_data_diff(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDataDiff>> {
    need_to(&st, &ctx, DBT_CR_READ, "read a data diff").await?;
    let mut run = None;
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        if k == "run" {
            run =
                Some(Uuid::parse_str(&v).map_err(|_| {
                    egret_core::Error::InvalidInput("run must be a CI run id".into())
                })?);
        }
    }
    Ok(Json(crate::data_diff::read(&st, &ctx, id, n, run).await?))
}
pub fn observability_router() -> Router<DbtState> {
    Router::new()
        .route("/ws/{workspace}/dbt/health/summary", get(health_summary))
        .route(
            "/ws/{workspace}/dbt/projects/{id}/health",
            get(project_health),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/health/failures",
            get(health_failures),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/catalog",
            get(list_catalog),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}",
            get(get_catalog_node),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}/history",
            get(get_catalog_node_history),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}/tests",
            get(get_catalog_node_tests),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/catalog/nodes/{node}/freshness",
            get(get_catalog_node_freshness),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/catalog/lineage",
            get(catalog_lineage),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/freshness",
            get(list_freshness),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/environments/{env}/freshness/check",
            post(check_freshness),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/freshness/snippet",
            post(freshness_snippet),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/data-diff",
            get(get_data_diff),
        )
}
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        health_summary,
        project_health,
        health_failures,
        list_catalog,
        get_catalog_node,
        get_catalog_node_history,
        get_catalog_node_tests,
        get_catalog_node_freshness,
        catalog_lineage,
        list_freshness,
        check_freshness,
        freshness_snippet,
        get_data_diff,
    ),
    components(schemas(
        DbtNodeHealth,
        DbtFreshnessStatus,
        DbtFreshnessMeasure,
        DbtFreshnessResourceType,
        DbtFreshnessPolicy,
        DbtFreshnessDto,
        DbtTrendPoint,
        DbtHealthState,
        DbtHealthPipelines,
        DbtHealthTests,
        DbtHealthFreshnessCounts,
        DbtHealthBuildTime,
        DbtHealthProjectRow,
        DbtHealthSummary,
        DbtHealthTotals,
        DbtHealthFailureKind,
        DbtHealthFailingSince,
        DbtHealthFailure,
        DbtHealthPartitionRow,
        DbtSlowModel,
        DbtProjectHealth,
        DbtHealthFailurePage,
        DbtCatalogLastBuild,
        DbtCatalogTestCounts,
        DbtCatalogItem,
        DbtCatalogPage,
        DbtCatalogColumn,
        DbtPublishedTable,
        DbtCatalogLast7d,
        DbtCatalogNode,
        DbtHistoryRelease,
        DbtNodeHistory,
        DbtTestSeverity,
        DbtTestHistoryPoint,
        DbtNodeTest,
        DbtNodeTests,
        DbtFreshnessPoint,
        DbtNodeFreshness,
        DbtCatalogLineage,
        DbtFreshnessPage,
        DbtFreshnessCheckRequest,
        DbtFreshnessCheckResponse,
        DbtFreshnessSnippetRequest,
        DbtSnippetAction,
        DbtFreshnessSnippet,
        DbtDataDiffResult,
        DbtDataDiffSkipReason,
        DbtDataDiffWarning,
        DbtDataDiffRows,
        DbtDataDiffKeys,
        DbtDataDiffTypeChange,
        DbtDataDiffColumn,
        DbtDataDiffModel,
        DbtDataDiff,
        DbtDataDiffSummary,
    ))
)]
pub(crate) struct ObservabilityApi;
