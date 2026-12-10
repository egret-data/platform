//! P4.4 unified Pipelines (contract stage): every route authorises, then answers 501
//! `not_implemented`. Pipeline-as-code, runs, partitions, backfills and pools land in the
//! following PRs; the shapes here are final. See `egret-dbt-api::pipeline` and
//! `drafts/p4.4-api-contract.md`.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::change_api::{body_error, need_to};
use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{
    DBT_DEPLOY, DBT_DEVELOP, DBT_JOB_RUN, DBT_MANAGE, DBT_PIPELINE_BACKFILL, DBT_PIPELINE_MANAGE,
    DBT_READ, DBT_RUN_READ,
};

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines",
    summary = "List pipelines of a project",
    description = "Pipelines are the `pipelines/*.yml` files of the dbt repository at `ref`. `summary` counts what needs attention in `env`. P4.4. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Option<Uuid>, Query, description = "Environment id: status, last run and partitions are for it"),
        ("ref" = Option<String>, Query, description = "`release:<n>` or `branch:<name>`; default the release pinned in `env`, else the newest"),
        ("q" = Option<String>, Query, description = "Name contains"),
        ("status" = Option<Vec<DbtPipelineStatus>>, Query, description = "Repeat; filters on the server so a cursor page stays complete"),
        ("trigger" = Option<String>, Query, description = "`schedule` or `asset`"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPipelinePage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_pipelines(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtPipelinePage>> {
    need_to(&st, &ctx, DBT_READ, "list pipelines").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}",
    summary = "Get a pipeline",
    description = "The file as `spec` and `source_yaml`, what the release compiled from it, and its state in each environment. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Pipeline name"),
        ("ref" = Option<String>, Query, description = "`release:<n>` or `branch:<name>`"),
        ("env" = Option<Uuid>, Query, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPipelineDetail),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _name)): Path<(String, Uuid, String)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtPipelineDetail>> {
    need_to(&st, &ctx, DBT_READ, "read a pipeline").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/validate",
    summary = "Validate a pipeline",
    description = "Pure: nothing is stored. Send exactly one of `spec` and `yaml`. `errors` and `warnings` carry stable `code`s (`egret-dbt-api::pipeline::issue_codes`). P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtValidatePipelineRequest,
    responses(
        (status = 200, description = "OK", body = DbtValidatePipelineResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Both or neither of `spec` and `yaml`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn validate_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    body: Result<Json<DbtValidatePipelineRequest>, JsonRejection>,
) -> DbtResult<Json<DbtValidatePipelineResponse>> {
    need_to(&st, &ctx, DBT_DEVELOP, "validate a pipeline").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/convert",
    summary = "Convert a pipeline between spec and yaml",
    description = "Spec to yaml prints the canonical form and keeps no comments. Yaml to spec reports `has_comments`: the form editor then goes read-only. Send exactly one of `spec` and `yaml`. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtConvertPipelineRequest,
    responses(
        (status = 200, description = "OK", body = DbtConvertPipelineResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Both or neither of `spec` and `yaml`", body = ErrorBody),
        (status = 422, description = "`yaml_syntax`: the yaml does not parse", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn convert_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    body: Result<Json<DbtConvertPipelineRequest>, JsonRejection>,
) -> DbtResult<Json<DbtConvertPipelineResponse>> {
    need_to(&st, &ctx, DBT_DEVELOP, "convert a pipeline").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/step-types",
    summary = "List pipeline step types",
    description = "Static, generated from the same schema as validation. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtStepTypeList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_step_types(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtStepTypeList>> {
    need_to(&st, &ctx, DBT_READ, "list step types").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/selector-preview",
    summary = "Count the models a selector matches",
    description = "Read from the manifest of `ref`. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("select" = Option<String>, Query, description = "dbt selector"),
        ("exclude" = Option<String>, Query, description = "dbt exclude selector"),
        ("ref" = Option<String>, Query, description = "`release:<n>` or `branch:<name>`"),
        ("env" = Option<Uuid>, Query, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtSelectorPreview),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`manifest_unavailable`: no manifest for the ref yet", body = ErrorBody),
        (status = 422, description = "`selector_invalid`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn selector_preview(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtSelectorPreview>> {
    need_to(&st, &ctx, DBT_READ, "preview a selector").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/runs",
    summary = "Run a pipeline now",
    description = "Runs the copy stamped into the release the environment pins, never the branch. A production full refresh needs `confirm` equal to the pipeline name and is audited. A run that finds the pool full is `queued` with `waiting`. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
        ("name" = String, Path, description = "Pipeline name"),
    ),
    request_body = DbtRunPipelineRequest,
    responses(
        (status = 202, description = "Accepted", body = DbtRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:manage and dbt:job:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`pipeline_not_deployed`, `pipeline_invalid`, `pipeline_overlap_skipped` or `partition_running`", body = ErrorBody),
        (status = 422, description = "`partition_required`, `partition_not_supported`, `partition_invalid`, `confirmation_required` or `invalid_vars`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn run_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _env, _name)): Path<(String, Uuid, Uuid, String)>,
    body: Result<Json<DbtRunPipelineRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtRunDto>)> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "run pipelines").await?;
    need_to(&st, &ctx, DBT_JOB_RUN, "run pipelines").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/partitions",
    summary = "Partition grid of a pipeline",
    description = "Latest state per key in an environment. `missing` keys are generated. At most 400 keys. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Pipeline name"),
        ("env" = Uuid, Query, description = "Environment id"),
        ("from" = Option<NaiveDate>, Query, description = "First key (default: `to` minus 13 days)"),
        ("to" = Option<NaiveDate>, Query, description = "Last key (default: today in the pipeline's time zone)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPartitionList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 422, description = "`range_too_large` or `partition_not_supported`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_pipeline_partitions(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _name)): Path<(String, Uuid, String)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtPartitionList>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read partitions").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/pause",
    summary = "Pause a pipeline's triggers in an environment",
    description = "Turns the triggers off without deleting anything. Run now and backfills still work. Idempotent. Send `{}` for no reason. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
        ("name" = String, Path, description = "Pipeline name"),
    ),
    request_body = DbtPausePipelineRequest,
    responses(
        (status = 200, description = "OK", body = DbtPipelinePauseState),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`pipeline_not_deployed`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn pause_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _env, _name)): Path<(String, Uuid, Uuid, String)>,
    body: Result<Json<DbtPausePipelineRequest>, JsonRejection>,
) -> DbtResult<Json<DbtPipelinePauseState>> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "pause pipelines").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/resume",
    summary = "Resume a pipeline's triggers in an environment",
    description = "Idempotent. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
        ("name" = String, Path, description = "Pipeline name"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPipelinePauseState),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`pipeline_not_deployed`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn resume_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _env, _name)): Path<(String, Uuid, Uuid, String)>,
) -> DbtResult<Json<DbtPipelinePauseState>> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "resume pipelines").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/rerun",
    summary = "Rerun a pipeline run",
    description = "`from=failed` uses `dbt retry` when the run is on the release the environment still pins and `run_results.json` is kept; otherwise 409 `retry_unavailable` and the client may ask again with `from=start`. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("run" = Uuid, Path, description = "Run id"),
    ),
    request_body = DbtRerunRequest,
    responses(
        (status = 202, description = "Accepted", body = DbtRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:manage and dbt:job:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`run_not_finished`, `run_not_rerunnable`, `retry_unavailable`, `pipeline_overlap_skipped` or `partition_running`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn rerun_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _run)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRerunRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtRunDto>)> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "rerun runs").await?;
    need_to(&st, &ctx, DBT_JOB_RUN, "rerun runs").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/runs",
    summary = "List runs of every project in the workspace",
    description = "Newest queued first. One keyset page over pipeline and job runs, backfills and CI runs; the cursor is opaque. CI rows need `dbt:cr:read`: without it they are left out, not refused. `hidden.ci` counts the CI runs the filters left out. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("project" = Option<Vec<Uuid>>, Query, description = "Repeat for several projects"),
        ("env" = Option<Vec<String>>, Query, description = "Environment names (not ids: names repeat across projects); repeat"),
        ("kind" = Option<Vec<DbtRunRowKind>>, Query, description = "Default `pipeline`, `job`, `backfill`; add `ci` to include CI runs"),
        ("pipeline" = Option<String>, Query, description = "Pipeline or job name"),
        ("model" = Option<String>, Query, description = "Runs that built a model with this `name` (or the last segment of its `unique_id`)"),
        ("status" = Option<Vec<DbtRunStatus>>, Query, description = "Repeat; `waiting` is queued with a `waiting` reason"),
        ("triggered_by" = Option<DbtRunRowTrigger>, Query, description = "Who or what started it"),
        ("partition" = Option<String>, Query, description = "`YYYY-MM-DD`"),
        ("parent_id" = Option<Uuid>, Query, description = "Child runs of a backfill"),
        ("since" = Option<DateTime<Utc>>, Query, description = "Queued at or after (sent by the client; none by default)"),
        ("until" = Option<DateTime<Utc>>, Query, description = "Queued before"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtWorkspaceRunPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`invalid_cursor` or `kind_not_supported`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_workspace_runs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtWorkspaceRunPage>> {
    need_to(&st, &ctx, DBT_RUN_READ, "list runs").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills/plan",
    summary = "Preview a backfill",
    description = "Nothing runs. Returns `plan_token`, an HMAC over the request and the state it was computed from, valid 15 minutes. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Pipeline name"),
    ),
    request_body = DbtBackfillPlanRequest,
    responses(
        (status = 200, description = "OK", body = DbtBackfillPlan),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`pipeline_not_deployed`", body = ErrorBody),
        (status = 422, description = "`range_too_large`, `partition_invalid`, `partition_not_supported` or `max_parallel_exceeds_pool`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn plan_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _name)): Path<(String, Uuid, String)>,
    body: Result<Json<DbtBackfillPlanRequest>, JsonRejection>,
) -> DbtResult<Json<DbtBackfillPlan>> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "plan backfills").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills",
    summary = "Start a backfill",
    description = "Needs the `plan_token` of a plan for the same request. Production: `confirm` equal to the pipeline name, and more than one partition to build waits for approval (`awaiting_approval`). Audited. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Pipeline name"),
    ),
    request_body = DbtCreateBackfillRequest,
    responses(
        (status = 202, description = "Accepted", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`plan_expired`, `plan_stale` or `backfill_overlap`", body = ErrorBody),
        (status = 422, description = "`plan_token_invalid`, `plan_mismatch`, `confirmation_required`, `range_too_large` or `max_parallel_exceeds_pool`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn create_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _name)): Path<(String, Uuid, String)>,
    body: Result<Json<DbtCreateBackfillRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtBackfillDto>)> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "start backfills").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills",
    summary = "List backfills of a project",
    description = "Newest first. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("pipeline" = Option<String>, Query, description = "Pipeline name"),
        ("env" = Option<Uuid>, Query, description = "Environment id"),
        ("status" = Option<Vec<DbtBackfillStatus>>, Query, description = "Repeat"),
        ("include" = Option<String>, Query, description = "`partitions` to embed the partition list"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_backfills(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtBackfillPage>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read backfills").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}",
    summary = "Get a backfill",
    description = "With all its partitions. There is no stream: poll it every 3 seconds while it is active. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read backfills").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/pause",
    summary = "Pause a backfill",
    description = "Stops starting partitions; runs that are running finish. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_not_active` or `backfill_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn pause_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "pause backfills").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/resume",
    summary = "Resume a backfill",
    description = "P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_not_active` or `backfill_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn resume_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "resume backfills").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/cancel",
    summary = "Cancel a backfill",
    description = "Cancels the partitions not started. `include_running` also cancels the running ones. Also withdraws one that waits for approval. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    request_body = DbtCancelBackfillRequest,
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_not_active`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn cancel_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtCancelBackfillRequest>, JsonRejection>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "cancel backfills").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/approve",
    summary = "Approve a backfill",
    description = "Same rule as a production deployment: not the requester, and the approver must be allowed to approve in the environment. Audited. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:deploy, or the dbt module is disabled for this workspace; `self_approval`", body = ErrorBody),
        (status = 409, description = "`backfill_not_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn approve_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_DEPLOY, "approve backfills").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/reject",
    summary = "Reject a backfill",
    description = "A reason of 1 to 1000 characters is required. Audited. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    request_body = DbtRejectBackfillRequest,
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:deploy, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`validation`: reason missing", body = ErrorBody),
        (status = 409, description = "`backfill_not_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn reject_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRejectBackfillRequest>, JsonRejection>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_DEPLOY, "reject backfills").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/partitions/{key}/rerun",
    summary = "Rerun one partition of a backfill",
    description = "A finished backfill goes back to `running`. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
        ("key" = String, Path, description = "Partition key"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`partition_running` or `backfill_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn rerun_backfill_partition(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill, _key)): Path<(String, Uuid, Uuid, String)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(
        &st,
        &ctx,
        DBT_PIPELINE_BACKFILL,
        "rerun backfill partitions",
    )
    .await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/rerun-failed",
    summary = "Rerun every failed partition of a backfill",
    description = "P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRerunFailedResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:backfill, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn rerun_backfill_failed(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRerunFailedResponse>> {
    need_to(
        &st,
        &ctx,
        DBT_PIPELINE_BACKFILL,
        "rerun failed backfill partitions",
    )
    .await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/pools",
    summary = "List pools",
    description = "Workspace pools with their slots, use and waiting runs, by environment type. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = DbtPoolList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_pools(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtPoolList>> {
    need_to(&st, &ctx, DBT_READ, "list pools").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/pools",
    summary = "Create a pool",
    description = "Audited. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtCreatePoolRequest,
    responses(
        (status = 201, description = "Created", body = DbtPoolDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`pool_exists`", body = ErrorBody),
        (status = 422, description = "`slots_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn create_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    body: Result<Json<DbtCreatePoolRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPoolDto>)> {
    need_to(&st, &ctx, DBT_MANAGE, "create pools").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/pools/{name}",
    summary = "Change a pool",
    description = "Lowering slots below the runs in use is allowed: they finish, new ones wait. Audited. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("name" = String, Path, description = "Pool name"),
    ),
    request_body = DbtUpdatePoolRequest,
    responses(
        (status = 200, description = "OK", body = DbtPoolDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pool_not_found`", body = ErrorBody),
        (status = 422, description = "`slots_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn update_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _name)): Path<(String, String)>,
    body: Result<Json<DbtUpdatePoolRequest>, JsonRejection>,
) -> DbtResult<Json<DbtPoolDto>> {
    need_to(&st, &ctx, DBT_MANAGE, "change pools").await?;
    let Json(_req) = body.map_err(body_error)?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/pools/{name}",
    summary = "Delete a pool",
    description = "Audited. P4.4 contract: 501 until its PR lands.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("name" = String, Path, description = "Pool name"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pool_not_found`", body = ErrorBody),
        (status = 409, description = "`pool_in_use`: pipelines still name it", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn delete_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _name)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_MANAGE, "delete pools").await?;
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

pub fn pipeline_router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines",
            get(list_pipelines),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/{name}",
            get(get_pipeline),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/validate",
            post(validate_pipeline),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/convert",
            post(convert_pipeline),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/step-types",
            get(list_step_types),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/selector-preview",
            get(selector_preview),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/runs",
            post(run_pipeline),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/partitions",
            get(list_pipeline_partitions),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/pause",
            post(pause_pipeline),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/resume",
            post(resume_pipeline),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/runs/{run}/rerun",
            post(rerun_run),
        )
        .route("/ws/{workspace}/dbt/runs", get(list_workspace_runs))
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills/plan",
            post(plan_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills",
            post(create_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills",
            get(list_backfills),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}",
            get(get_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/pause",
            post(pause_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/resume",
            post(resume_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/cancel",
            post(cancel_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/approve",
            post(approve_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/reject",
            post(reject_backfill),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/partitions/{key}/rerun",
            post(rerun_backfill_partition),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/rerun-failed",
            post(rerun_backfill_failed),
        )
        .route(
            "/ws/{workspace}/dbt/pools",
            get(list_pools).post(create_pool),
        )
        .route(
            "/ws/{workspace}/dbt/pools/{name}",
            patch(update_pool).delete(delete_pool),
        )
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_pipelines,
        get_pipeline,
        validate_pipeline,
        convert_pipeline,
        list_step_types,
        selector_preview,
        run_pipeline,
        list_pipeline_partitions,
        pause_pipeline,
        resume_pipeline,
        rerun_run,
        list_workspace_runs,
        plan_backfill,
        create_backfill,
        list_backfills,
        get_backfill,
        pause_backfill,
        resume_backfill,
        cancel_backfill,
        approve_backfill,
        reject_backfill,
        rerun_backfill_partition,
        rerun_backfill_failed,
        list_pools,
        create_pool,
        update_pool,
        delete_pool,
    ),
    components(schemas(
        DbtEnvRef,
        DbtResourceType,
        DbtRunFailKind,
        DbtRunTrigger,
        DbtRunProgress,
        DbtFailingSince,
        DbtStepOnFailure,
        DbtPipelineTriggerStatus,
        DbtPipelinePoolState,
        DbtSelectorUnit,
        DbtRunSourceKind,
        DbtRunSourceStatus,
        DbtRunSource,
        DbtUserRef,
        DbtWaitKind,
        DbtRunWaiting,
        DbtRunKind,
        DbtRunInputs,
        DbtModelRunStatus,
        DbtRunModel,
        DbtRunFailed,
        DbtRerunBlock,
        DbtRerunState,
        DbtPartitionKind,
        DbtPipelinePartition,
        DbtPipelineTrigger,
        DbtStepType,
        DbtPipelineStepDto,
        DbtPipelineOverlap,
        DbtPipelineNotifyTarget,
        DbtPipelineNotify,
        DbtInputType,
        DbtPipelineInput,
        DbtPipelineSpec,
        DbtPipelineIssue,
        DbtPipelineStatus,
        DbtPipelineSource,
        DbtPipelineTriggerInfo,
        DbtPipelineLastRun,
        DbtPartitionStatus,
        DbtPartitionCell,
        DbtPipelineError,
        DbtPipelineListItem,
        DbtPipelineSummary,
        DbtPipelinePage,
        DbtPipelineCompiled,
        DbtPipelineEnvState,
        DbtPipelineDetail,
        DbtValidatePipelineRequest,
        DbtGraphNode,
        DbtGraphEdge,
        DbtPipelineGraph,
        DbtSelectorMatch,
        DbtValidatePipelineResponse,
        DbtConvertPipelineRequest,
        DbtConvertPipelineResponse,
        DbtStepTypeDto,
        DbtStepTypeList,
        DbtSelectorModel,
        DbtSelectorPreview,
        DbtRunPipelineRequest,
        DbtPartitionDto,
        DbtDateRange,
        DbtPartitionPipeline,
        DbtPartitionList,
        DbtPausePipelineRequest,
        DbtPipelinePauseState,
        DbtRerunFrom,
        DbtRerunRequest,
        DbtRunRowKind,
        DbtRunRowTrigger,
        DbtRunRowChildren,
        DbtRunRowDto,
        DbtHiddenRuns,
        DbtWorkspaceRunPage,
        DbtBackfillMode,
        DbtBackfillPlanRequest,
        DbtPlanAction,
        DbtPlanReason,
        DbtEstimateBasis,
        DbtBackfillPlanSummary,
        DbtBackfillPlanModel,
        DbtPlanBlockedBy,
        DbtPlanPartition,
        DbtPlanPool,
        DbtPlanWarning,
        DbtBackfillPlan,
        DbtCreateBackfillRequest,
        DbtBackfillStatus,
        DbtBackfillPartitionStatus,
        DbtBackfillProgress,
        DbtBackfillPartition,
        DbtBackfillApproval,
        DbtBackfillPool,
        DbtBackfillDto,
        DbtBackfillPage,
        DbtCancelBackfillRequest,
        DbtRejectBackfillRequest,
        DbtRerunFailedResponse,
        DbtPoolSlots,
        DbtPoolPipelineRef,
        DbtPoolDto,
        DbtPoolList,
        DbtCreatePoolRequest,
        DbtUpdatePoolRequest,
    ))
)]
pub(crate) struct PipelineApi;
