//! P4.4 unified Pipelines: pipeline-as-code, runs, partitions and backfills are real routes.
//! Run now, rerun and backfill need a job executor and answer 503 `dbt_not_configured` without
//! one. Pools (list, create, read, change, delete) are real too. See
//! `egret-dbt-api::pipeline` and `drafts/p4.4-api-contract.md`.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use sqlx::FromRow;
use uuid::Uuid;

use crate::change_api::{body_error, need_to};
use crate::error::{DbtHttpError, DbtResult};
use crate::pipeline_spec;
use crate::pipeline_store::{PipelineRepo, Resolved, Stored};
use crate::routes::DbtState;
use crate::{
    DBT_DEPLOY, DBT_DEVELOP, DBT_JOB_RUN, DBT_MANAGE, DBT_PIPELINE_BACKFILL, DBT_PIPELINE_MANAGE,
    DBT_READ, DBT_RUN_READ,
};

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines",
    summary = "List pipelines of a project",
    description = "Pipelines are the `pipelines/*.yml` files of the dbt repository at `ref`. `summary` counts what needs attention in `env`. `last_run` is filled only for a caller who also has `dbt:run:read`, like `GET /dbt/runs`; otherwise it is `null`.",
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
    ),
)]
async fn list_pipelines(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtPipelinePage>> {
    need_to(&st, &ctx, DBT_READ, "list pipelines").await?;
    let q = ListQuery::parse(raw.as_deref().unwrap_or_default())?;
    let ws = ctx.workspace_id.0;
    let repo = PipelineRepo::new(st.projects.db());
    let Some(at) = repo.resolve(ws, id, q.git_ref.as_deref(), q.env).await? else {
        return Ok(Json(empty_page()));
    };
    let stored = repo.list(at.release_id).await?;
    let live = list_state(&st, &at, &stored).await?;
    let mut allowlist = std::collections::HashMap::new();
    for s in &stored {
        if s.invalid() {
            continue;
        }
        let Some(spec) = s.spec.as_ref() else {
            continue;
        };
        if let Some(issue) = crate::gate_ops::allowlist_issues(&st.projects.db(), id, spec)
            .await?
            .into_iter()
            .next()
        {
            allowlist.insert(s.name.clone(), issue);
        }
    }
    let mut page = page_of(&at, &stored, &q, &live, &allowlist);
    // `last_run` names a run (id, status, partition), so like `GET /dbt/runs` it needs
    // `dbt:run:read`; a caller with `dbt:read` alone gets the list with `last_run: null`.
    let with_runs = match egret_core::authz::require(&*st.pdp, &ctx, DBT_RUN_READ).await {
        Ok(()) => true,
        Err(egret_core::Error::Forbidden) => false,
        Err(e) => return Err(e.into()),
    };
    let last = match (&at.env, deployed_in_env(&at)) {
        (Some(pin), true) if with_runs => {
            let names: Vec<String> = page.items.iter().map(|i| i.name.clone()).collect();
            last_runs(&st.projects.db(), ws, id, pin.env.id, &names).await?
        }
        _ => Default::default(),
    };
    let designs = crate::design_store::by_pipeline(&st, id).await?;
    for item in &mut page.items {
        item.last_run = last.get(&item.name).cloned();
        item.design = designs.get(&item.name).cloned();
        item.stage = crate::design_store::stage_of(
            item.status,
            q.env.is_some(),
            item.release_id.is_some(),
            item.design.as_ref(),
        );
    }
    Ok(Json(page))
}
#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}",
    summary = "Get a pipeline",
    description = "The file as `spec` and `source_yaml`, what the release compiled from it, and its state in each environment.",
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
    ),
)]
async fn get_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtPipelineDetail>> {
    need_to(&st, &ctx, DBT_READ, "read a pipeline").await?;
    let q = ListQuery::parse(raw.as_deref().unwrap_or_default())?;
    let ws = ctx.workspace_id.0;
    let repo = PipelineRepo::new(st.projects.db());
    let not_found = || ApiError::Domain(DbtHttpError::PipelineNotFound);
    let at = repo
        .resolve(ws, id, q.git_ref.as_deref(), q.env)
        .await?
        .ok_or_else(not_found)?;
    let stored = repo
        .get(at.release_id, &name)
        .await?
        .ok_or_else(not_found)?;
    let mut envs = Vec::new();
    let state = crate::pipeline_state::PipelineStateRepo::new(st.projects.db());
    for pin in repo.envs(ws, id).await? {
        let pause = state.state(pin.env.id, &name).await?;
        let copy = match pin.release_id {
            Some(r) => repo.get(r, &name).await?,
            None => None,
        };
        envs.push(DbtPipelineEnvState {
            release_id: copy.as_ref().and(pin.release_id),
            status: match &copy {
                None => DbtPipelineStatus::NotDeployed,
                Some(c) if c.invalid() => DbtPipelineStatus::Invalid,
                Some(_) => DbtPipelineStatus::Ok,
            },
            env: pin.env,
            paused: pause.paused,
            paused_by: pause.paused_by,
            paused_at: pause.paused_at,
        });
    }
    Ok(Json(detail_of(&at, &stored, envs, q.env)))
}
#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/validate",
    summary = "Validate a pipeline",
    description = "Nothing is stored. Send exactly one of `spec` and `yaml`. `errors` and `warnings` carry stable `code`s (`egret-dbt-api::pipeline::issue_codes`).",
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
    ),
)]
async fn validate_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtValidatePipelineRequest>, JsonRejection>,
) -> DbtResult<Json<DbtValidatePipelineResponse>> {
    need_to(&st, &ctx, DBT_DEVELOP, "validate a pipeline").await?;
    let Json(req) = body.map_err(body_error)?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    one_of(req.spec.is_some(), req.yaml.is_some())?;
    let spec = req.spec.clone().or_else(|| {
        req.yaml
            .as_deref()
            .and_then(|y| pipeline_spec::parse_yaml(y).ok())
            .map(|p| p.spec)
    });
    let declared: std::collections::BTreeSet<String> =
        crate::external_asset_store::ExternalAssetRepo::new(st.projects.db())
            .names(id)
            .await?
            .into_iter()
            .collect();
    let mut out = validate_request(req.spec, req.yaml.as_deref(), &declared);
    if let Some(spec) = spec {
        out.warnings
            .extend(crate::step_issues::runtime_issues(&st, id, &spec).await);
        let db = st.jobs.repo.db();
        out.warnings
            .extend(crate::pipeline_notify::slack_warnings(&db, ctx.workspace_id.0, &spec).await);
        let mut more =
            crate::pipeline_notify::member_issues(&st.jobs.repo, ctx.workspace_id.0, &spec).await;
        more.extend(crate::step_issues::kind_issues(&st, &ctx, &spec).await);
        let may_query = egret_core::authz::require(&*st.pdp, &ctx, "query:run")
            .await
            .is_ok();
        more.extend(
            crate::pipeline_sql::connection_issues(
                &st.jobs.repo.db(),
                ctx.workspace_id.0,
                &spec,
                may_query,
            )
            .await,
        );
        if let Some(probe) = &st.objects {
            let may_read = egret_core::authz::require(
                &*st.pdp,
                &ctx.principal,
                crate::step_exec::STORAGE_READ,
            )
            .await
            .is_ok();
            more.extend(
                crate::pipeline_wait::location_issues(
                    &**probe,
                    ctx.workspace_id.0,
                    &spec,
                    may_read,
                )
                .await,
            );
        }
        more.extend(crate::step_script::script_issues(&st, &ctx, &spec).await);
        more.extend(crate::step_run_operation::permission_issues(&st, &ctx, &spec).await);
        more.extend(crate::gate_ops::allowlist_issues(&st.projects.db(), id, &spec).await?);
        if !more.is_empty() {
            out.valid = false;
            out.errors.extend(more);
        }
    }
    Ok(Json(out))
}
#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/convert",
    summary = "Convert a pipeline between spec and yaml",
    description = "Spec to yaml prints the canonical form and keeps no comments. Yaml to spec reports `has_comments`: the form editor then goes read-only. Send exactly one of `spec` and `yaml`.",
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
    ),
)]
async fn convert_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtConvertPipelineRequest>, JsonRejection>,
) -> DbtResult<Json<DbtConvertPipelineResponse>> {
    need_to(&st, &ctx, DBT_DEVELOP, "convert a pipeline").await?;
    let Json(req) = body.map_err(body_error)?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    one_of(req.spec.is_some(), req.yaml.is_some())?;
    convert_request(req.spec, req.yaml.as_deref()).map(Json)
}
#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/step-types",
    summary = "List pipeline step types",
    description = "Static, generated from the same schema as validation.",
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
    ),
)]
async fn list_step_types(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtStepTypeList>> {
    need_to(&st, &ctx, DBT_READ, "list step types").await?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    Ok(Json(pipeline_spec::step_types()))
}
/// How many flows one report lists.
const LEGACY_REPORT_LIMIT: i64 = 1000;

fn legacy_port(
    st: &DbtState,
) -> DbtResult<&std::sync::Arc<dyn egret_dbt_api::ports::LegacyFlowPort>> {
    st.legacy_flows
        .as_ref()
        .ok_or(ApiError::Domain(DbtHttpError::NotConfigured))
}

/// `dbt:develop` to see or turn a flow into a draft, and `workflow:read` because the draft shows
/// the flow's source.
async fn need_legacy(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    what: &str,
) -> DbtResult<()> {
    need_to(st, ctx, DBT_DEVELOP, what).await?;
    need_to(st, ctx, "workflow:read", what).await
}

/// `workflow:read` on this one flow: a grant or a deny on the flow, its folder, the workspace or
/// the platform all reach it, as in the workflow routes. `Ok(false)` is a refusal.
async fn may_read_flow(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    f: &egret_dbt_api::ports::LegacyFlowSource,
) -> DbtResult<bool> {
    let obj = egret_core::authz::ObjectRef {
        kind: "workflow".into(),
        id: f.id,
        folder_id: f.folder_id,
        workspace_id: ctx.workspace_id,
    };
    match egret_core::authz::require_object(&*st.pdp, ctx, "workflow:read", obj).await {
        Ok(()) => Ok(true),
        Err(egret_core::Error::Forbidden) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn connection_map(rows: Vec<(Uuid, String)>) -> std::collections::HashMap<Uuid, String> {
    rows.into_iter().collect()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/legacy-flows",
    summary = "Report the workspace's own workflows against pipelines",
    description = "Lists the workflows people wrote in this workspace that the caller may read (`workflow:read` on the flow itself, so a deny on a flow or its folder leaves it out; egret's hidden schedule flows and trashed flows are left out too) and says for each whether it maps to a pipeline: `mappable`, or `reasons` (stable `code`s: `source_invalid`, `flow_property_unsupported`, `error_handlers_unsupported`, `trigger_unsupported`, `trigger_option_unsupported`, `task_type_unsupported`, `flowable_unsupported`, `property_unsupported`, `retry_unsupported`, `template_unsupported`, `value_unsupported`, `sql_rows_unsupported`, `connection_unknown`). Read-only: no flow is changed and nothing is stored. The workspace's flows, not the project's: the project is only where the draft would live. Newest first, at most 1000 (`truncated`).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtLegacyFlowReport),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop or workflow:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: the workflow engine is not part of this server", body = ErrorBody),
    ),
)]
async fn legacy_flow_report(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtLegacyFlowReport>> {
    need_legacy(&st, &ctx, "report on workflows").await?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    let port = legacy_port(&st)?;
    let ws = ctx.workspace_id.0;
    let (flows, truncated) = port.list(ws, LEGACY_REPORT_LIMIT).await?;
    let conns = connection_map(port.connections(ws).await?);
    let mut out = vec![];
    for f in flows {
        // A flow the caller may not read is left out, as if it were not there: its name and the
        // reasons drawn from its source would show what the policy hides.
        if !may_read_flow(&st, &ctx, &f).await? {
            continue;
        }
        let (enabled, mappable, name, reasons, notes) =
            match crate::flow_export::map_flow(&f.source, &f.flow_id, &conns) {
                Ok(m) => (m.enabled, true, Some(m.spec.name), vec![], m.notes),
                Err(r) => (flow_enabled(&f.source), false, None, r, vec![]),
            };
        out.push(DbtLegacyFlow {
            id: f.id,
            namespace: f.namespace,
            flow_id: f.flow_id,
            enabled,
            mappable,
            pipeline_name: name,
            reasons,
            notes,
        });
    }
    let mappable = out.iter().filter(|f| f.mappable).count() as i32;
    Ok(Json(DbtLegacyFlowReport {
        total: out.len() as i32,
        mappable,
        not_mappable: out.len() as i32 - mappable,
        flows: out,
        truncated,
    }))
}

fn flow_enabled(source: &str) -> bool {
    serde_norway::from_str::<serde_json::Value>(source)
        .ok()
        .and_then(|v| v.get("disabled").and_then(serde_json::Value::as_bool))
        != Some(true)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/legacy-flows/{flow}/export",
    summary = "Export a workflow as a draft pipeline",
    description = "Maps one workflow to a pipeline draft and returns it as `yaml` (a `pipelines/<name>.yml` file) and `spec`, with what `validate` says about it in `errors` and `warnings`. A flow that cannot be mapped answers 200 with `mappable: false`, `reasons` and no draft. Nothing is stored, the flow is not changed or deleted, and no trigger other than the flow's own schedules is added. A draft is a starting point: an `egret.sql` task has no `catalog`, so the draft leaves it empty and `validate` reports it. The export is audited as `dbt.pipeline.legacy_flow_export` (ids and names, never the source). To use the draft, commit the file and deploy it as any pipeline (`pipeline:manage`).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("flow" = Uuid, Path, description = "Workflow id (from the report)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtLegacyFlowExport),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop or workflow:read (on the workspace or on this flow), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or flow not found (a trashed flow, egret's own hidden flow and another workspace's flow are all not found)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: the workflow engine is not part of this server", body = ErrorBody),
    ),
)]
async fn legacy_flow_export(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, flow)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtLegacyFlowExport>> {
    need_legacy(&st, &ctx, "export a workflow as a pipeline").await?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    let port = legacy_port(&st)?;
    let ws = ctx.workspace_id.0;
    let f = port.get(ws, flow).await?;
    if !may_read_flow(&st, &ctx, &f).await? {
        return Err(ApiError::from(egret_core::Error::Forbidden));
    }
    let conns = connection_map(port.connections(ws).await?);
    let out = match crate::flow_export::map_flow(&f.source, &f.flow_id, &conns) {
        Ok(m) => {
            let checked = pipeline_spec::check(&m.spec, Some(&m.spec.name));
            DbtLegacyFlowExport {
                id: f.id,
                mappable: true,
                reasons: vec![],
                notes: m.notes,
                yaml: Some(pipeline_spec::to_yaml(&m.spec)),
                spec: Some(m.spec),
                errors: checked.errors,
                warnings: checked.warnings,
            }
        }
        Err(reasons) => DbtLegacyFlowExport {
            id: f.id,
            mappable: false,
            reasons,
            notes: vec![],
            yaml: None,
            spec: None,
            errors: vec![],
            warnings: vec![],
        },
    };
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.pipeline.legacy_flow_export",
        "workflow",
        Some(f.id.to_string()),
        serde_json::json!({
            "project_id": id,
            "namespace": f.namespace,
            "flow_id": f.flow_id,
            "mappable": out.mappable,
            "reason_codes": out.reasons.iter().map(|r| r.code.clone()).collect::<Vec<_>>(),
        }),
    ));
    Ok(Json(out))
}
#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/selector-preview",
    summary = "Count the models a selector matches",
    description = "Counts the models, seeds and snapshots a dbt selector matches in a stored manifest: the one of `ref`, else the release pinned to `env` (or, unpinned, its newest successful run), else the project's newest release. It never compiles: a ref with no manifest yet is 409. `branch:` is accepted for the default branch only. Supports names and globs, `tag:`, `path:`, `+x`, `x+`, `N+x`, `x+N` (N at most 20), `@x`, a space for union and a comma for intersection; any other method is 422 `selector_invalid`. A bare value is a model, seed or snapshot name (or a glob of one): a directory or package name such as `staging` matches 0, so use `path:`, and a value with a `.` (package, fqn or file name) is 422. An empty `select` is every model.",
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
        (status = 400, description = "`ref` is not `release:<n>` or `branch:<name>`, or `env` is not an id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`manifest_unavailable`: no manifest for the ref yet", body = ErrorBody),
        (status = 422, description = "`selector_invalid`: a malformed selector, a method or value the preview does not count (a bare value with a `.`), or more than 100 parts", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn selector_preview(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtSelectorPreview>> {
    need_to(&st, &ctx, DBT_READ, "preview a selector").await?;
    let ws = ctx.workspace_id.0;
    let project = st.projects.get(ws, id).await?;
    let (mut select, mut exclude, mut git_ref, mut env) =
        (String::new(), String::new(), None, None);
    for (k, v) in url::form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "select" => select = v.into_owned(),
            "exclude" => exclude = v.into_owned(),
            "ref" => git_ref = Some(v.into_owned()),
            "env" => {
                env =
                    Some(v.parse::<Uuid>().map_err(|_| {
                        ApiError::Domain(DbtHttpError::Validation("env is not an id"))
                    })?)
            }
            _ => {}
        }
    }
    let src = crate::selector_source::resolve(&st, ws, &project, git_ref.as_deref(), env).await?;
    // Parsing a manifest is CPU work of milliseconds to a second: off the async threads.
    let picked = tokio::task::spawn_blocking(move || {
        let m = crate::plan::parse_manifest(&src.manifest)
            .inspect_err(|e| {
                tracing::warn!(git_ref = %src.git_ref, error = %e, "selector preview: the stored manifest does not parse");
            })
            .ok()?;
        Some((
            crate::selector::select(&m, &select, &exclude),
            src.git_ref,
            src.sha,
        ))
    })
    .await
    .map_err(|e| ApiError::from(egret_core::Error::Internal(e.into())))?;
    // A stored manifest that does not parse is as good as none.
    let (picked, git_ref, sha) =
        picked.ok_or(ApiError::Domain(DbtHttpError::ManifestUnavailable))?;
    let picked = picked.map_err(|e| {
        ApiError::Domain(match e {
            // The manifest cannot answer a graph question: as good as none.
            crate::selector::SelectorError::NoGraph => DbtHttpError::ManifestUnavailable,
            e => DbtHttpError::SelectorInvalid(e.to_string()),
        })
    })?;
    const SHOWN: usize = 50;
    Ok(Json(DbtSelectorPreview {
        count: i32::try_from(picked.len()).unwrap_or(i32::MAX),
        truncated: picked.len() > SHOWN,
        models: picked
            .into_iter()
            .take(SHOWN)
            .map(|n| DbtSelectorModel {
                unique_id: n.unique_id,
                name: n.name,
                path: n.path,
            })
            .collect(),
        source: DbtPipelineSource { git_ref, sha },
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/runs",
    summary = "Run a pipeline now",
    description = "Runs the copy stamped into the release the environment pins, never the branch. A production full refresh needs `confirm` equal to the pipeline name and is audited. A run that finds the pool full is `queued` with `waiting`. `vars` (only keys declared in `inputs`, typed as declared) and the `partition` key (as `egret_partition`) are given to every dbt step as one `--vars` JSON argument.",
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
        (status = 400, description = "`kind_not_supported`: the pipeline file has a step the job runner cannot run yet", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:manage and dbt:job:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`pipeline_not_deployed`, `pipeline_invalid`, `pipeline_overlap_skipped`, `partition_running` or `wap_build_refused`; `engine_runtime_required`: a step kind needs the engine runtime", body = ErrorBody),
        (status = 422, description = "`partition_required`, `partition_not_supported`, `partition_invalid`, `confirmation_required` or `invalid_vars`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: no job executor is configured on this server (`dbt.job_executor = none`)", body = ErrorBody),
    ),
)]
async fn run_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env, name)): Path<(String, Uuid, Uuid, String)>,
    body: Result<Json<DbtRunPipelineRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtRunDto>)> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "run pipelines").await?;
    need_to(&st, &ctx, DBT_JOB_RUN, "run pipelines").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    let repo = PipelineRepo::new(st.projects.db());
    let pin = repo
        .envs(ws, id)
        .await?
        .into_iter()
        .find(|p| p.env.id == env)
        .ok_or(ApiError::Domain(DbtHttpError::PipelineNotFound))?;
    let stored = match pin.release_id {
        Some(r) => repo.get(r, &name).await?,
        None => None,
    };
    let runs = crate::pipeline_run::PipelineRunRepo::new(st.projects.db());
    let Some(stored) = stored else {
        return Err(ApiError::Domain(if runs.known(id, &name).await? {
            DbtHttpError::PipelineNotDeployed
        } else {
            DbtHttpError::PipelineNotFound
        }));
    };
    let spec = match (&stored.spec, stored.invalid()) {
        (Some(s), false) => s,
        _ => return Err(ApiError::Domain(DbtHttpError::PipelineInvalid)),
    };
    let plan = crate::pipeline_run::plan(spec, &req, pin.env.deployment_type, chrono::Utc::now())?;
    crate::pipeline_run::allow_macros(&st.projects.db(), id, &plan).await?;
    if !st.jobs.enabled() {
        return Err(ApiError::Domain(DbtHttpError::NotConfigured));
    }
    let on_overlap = spec.on_overlap;
    let engine = st.jobs.engine_route(env, &name).await;
    let created = runs
        .create_on(
            engine.is_some(),
            id,
            env,
            &name,
            on_overlap,
            &plan,
            crate::pipeline_run::RunBy::User(ctx.principal.user_id.0),
            None,
            None,
        )
        .await?;
    let run = match created {
        Ok(run) => run,
        Err(crate::pipeline_run::Refused::Overlap) => {
            return Err(ApiError::Domain(DbtHttpError::PipelineOverlapSkipped))
        }
        Err(crate::pipeline_run::Refused::PartitionRunning) => {
            return Err(ApiError::Domain(DbtHttpError::PartitionRunning))
        }
        Err(crate::pipeline_run::Refused::AlreadyTriggered) => {
            return Err(ApiError::Domain(DbtHttpError::PartitionRunning))
        }
    };
    // Variable values can carry secrets: the audit names the keys only.
    let var_keys: Vec<&String> = plan
        .vars
        .as_ref()
        .and_then(|v| v.as_object())
        .map(|m| m.keys().collect())
        .unwrap_or_default();
    // A `dbt.run_operation` step is audited by the name of its macro, never by its arguments.
    let macros: Vec<&str> = plan
        .steps
        .iter()
        .filter_map(|s| crate::run_operation::macro_of(&s.command))
        .collect();
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.pipeline.run",
        "dbt_run",
        Some(run.to_string()),
        serde_json::json!({
            "pipeline": name,
            "environment_id": env,
            "partition": plan.partition,
            "full_refresh": plan.full_refresh,
            "var_keys": var_keys,
            "macros": macros,
        }),
    ));
    match engine {
        Some(w) => st.jobs.engine_launch(w, env, &name, run).await,
        None => {
            let _ = st.jobs.tick().await;
        }
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(st.jobs.repo.get(ws, id, run).await?),
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/partitions",
    summary = "Partition grid of a pipeline",
    description = "Latest state per key in an environment, kept from the runs. `missing` keys are generated, from the pipeline's `start`. At most 400 keys (`range_too_large`).",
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
        (status = 400, description = "`env` is missing, or `env`, `from` or `to` is malformed", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`pipeline_invalid`: the stored pipeline's time zone does not parse", body = ErrorBody),
        (status = 422, description = "`partition_invalid` (`from` is after `to`), `range_too_large` or `partition_not_supported`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_pipeline_partitions(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtPartitionList>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read partitions").await?;
    let (mut env, mut from, mut to) = (None, None, None);
    for (k, v) in url::form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "env" => env = Some(v.parse::<Uuid>().map_err(|_| bad("invalid env"))?),
            "from" => from = Some(v.parse::<NaiveDate>().map_err(|_| bad("invalid from"))?),
            "to" => to = Some(v.parse::<NaiveDate>().map_err(|_| bad("invalid to"))?),
            _ => {}
        }
    }
    let env = env.ok_or_else(|| bad("env is required"))?;
    let (_, stored) = pinned(&st, &ctx, id, env, &name).await?;
    let not_found = || ApiError::Domain(DbtHttpError::PipelineNotFound);
    let spec = stored.and_then(|s| s.spec).ok_or_else(not_found)?;
    let part = spec
        .partition
        .ok_or(ApiError::Domain(DbtHttpError::PartitionNotSupported))?;
    // A stored spec passed validation, so a zone that does not parse is a spec that no longer
    // validates, not a pipeline that is missing.
    let tz: chrono_tz::Tz = part
        .timezone
        .parse()
        .map_err(|_| ApiError::Domain(DbtHttpError::PipelineInvalid))?;
    let to = to.unwrap_or_else(|| chrono::Utc::now().with_timezone(&tz).date_naive());
    // `to` may be the first day `NaiveDate` can hold; the default `from` then stops there.
    let from = from.unwrap_or_else(|| {
        to.checked_sub_signed(chrono::Duration::days(13))
            .unwrap_or(NaiveDate::MIN)
    });
    let keys = crate::pipeline_state::keys(from, to, part.start)?;
    let items = crate::pipeline_state::PipelineStateRepo::new(st.projects.db())
        .grid(env, &name, &keys)
        .await?;
    Ok(Json(DbtPartitionList {
        items,
        range: DbtDateRange { from, to },
        pipeline: DbtPartitionPipeline {
            name,
            partition: part,
        },
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/pause",
    summary = "Pause a pipeline's triggers in an environment",
    description = "Records that the pipeline's triggers are off in this environment, without deleting anything. Run now and backfills still work. Idempotent: pausing a paused pipeline keeps who and when. Send `{}` for no reason; a reason is cut at 200 characters. Audited as `dbt.pipeline.pause` when it changes the state.",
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
    ),
)]
async fn pause_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env, name)): Path<(String, Uuid, Uuid, String)>,
    body: Result<Json<DbtPausePipelineRequest>, JsonRejection>,
) -> DbtResult<Json<DbtPipelinePauseState>> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "pause pipelines").await?;
    let Json(req) = body.map_err(body_error)?;
    deployed(&st, &ctx, id, env, &name).await?;
    let state = crate::pipeline_state::PipelineStateRepo::new(st.projects.db());
    let (now, changed) = state
        .pause(
            env,
            id,
            &name,
            ctx.principal.user_id.0,
            req.reason.as_deref(),
        )
        .await?;
    if changed {
        audit_pause(&st, &ctx, "dbt.pipeline.pause", &name, env);
    }
    crate::pipeline_flows::sync_pipeline(
        &st.pipeline_flows,
        &st.projects.db(),
        ctx.workspace_id.0,
        env,
        &name,
    )
    .await;
    Ok(Json(now))
}

fn audit_pause(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    action: &str,
    name: &str,
    env: Uuid,
) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_pipeline",
        Some(name.to_string()),
        serde_json::json!({"pipeline": name, "environment_id": env}),
    ));
}

/// The environment and, when its pinned release has the file, the stored pipeline. 404 when the
/// environment is not this project's (or workspace's).
async fn pinned(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    env: Uuid,
    name: &str,
) -> DbtResult<(crate::pipeline_store::EnvPin, Option<Stored>)> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    let repo = PipelineRepo::new(st.projects.db());
    let pin = repo
        .envs(ws, id)
        .await?
        .into_iter()
        .find(|p| p.env.id == env)
        .ok_or(ApiError::Domain(DbtHttpError::PipelineNotFound))?;
    let stored = match pin.release_id {
        Some(r) => repo.get(r, name).await?,
        None => None,
    };
    Ok((pin, stored))
}

/// 409 `pipeline_not_deployed` when the environment's release lacks the file, 404 when no
/// release of the project ever had it.
async fn deployed(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    env: Uuid,
    name: &str,
) -> DbtResult<()> {
    let (_, stored) = pinned(st, ctx, id, env, name).await?;
    if stored.is_some() {
        return Ok(());
    }
    let known = crate::pipeline_run::PipelineRunRepo::new(st.projects.db())
        .known(id, name)
        .await?;
    Err(ApiError::Domain(if known {
        DbtHttpError::PipelineNotDeployed
    } else {
        DbtHttpError::PipelineNotFound
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/pipelines/{name}/resume",
    summary = "Resume a pipeline's triggers in an environment",
    description = "Idempotent. Audited as `dbt.pipeline.resume` when it changes the state.",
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
    ),
)]
async fn resume_pipeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env, name)): Path<(String, Uuid, Uuid, String)>,
) -> DbtResult<Json<DbtPipelinePauseState>> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "resume pipelines").await?;
    deployed(&st, &ctx, id, env, &name).await?;
    let state = crate::pipeline_state::PipelineStateRepo::new(st.projects.db());
    let (now, changed) = state.resume(env, &name).await?;
    if changed {
        audit_pause(&st, &ctx, "dbt.pipeline.resume", &name, env);
    }
    crate::pipeline_flows::sync_pipeline(
        &st.pipeline_flows,
        &st.projects.db(),
        ctx.workspace_id.0,
        env,
        &name,
    )
    .await;
    Ok(Json(now))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/rerun",
    summary = "Rerun a pipeline run",
    description = "Starts a new run of the same pipeline, environment, partition and vars; `retry_of` names the run it repeats. `from=start` runs every step of the release the environment pins now. `from=failed` runs only the steps that did not succeed, and only on the release that ran them (otherwise 409 `retry_unavailable` and the client may ask again with `from=start`). The request has no `confirm` field. `full_refresh` is not inherited: it defaults to false, and on production a full refresh is refused with 422 `confirmation_required`; to full-refresh a production pipeline use Run now (`confirm` = the pipeline name).",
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
        (status = 400, description = "`kind_not_supported`: the pipeline in the release the environment pins now has a step the job runner cannot run yet", body = ErrorBody),
        (status = 403, description = "Missing dbt:read and pipeline:manage and dbt:job:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`run_not_finished`, `run_not_rerunnable`, `retry_unavailable`, `pipeline_overlap_skipped`, `partition_running` or `wap_build_refused`; `engine_runtime_required`", body = ErrorBody),
        (status = 404, description = "Project, run or pipeline not found", body = ErrorBody),
        (status = 422, description = "`confirmation_required`, `partition_invalid` or `invalid_vars`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: no job executor is configured on this server (`dbt.job_executor = none`)", body = ErrorBody),
    ),
)]
async fn rerun_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, run)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRerunRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtRunDto>)> {
    need_to(&st, &ctx, DBT_PIPELINE_MANAGE, "rerun runs").await?;
    need_to(&st, &ctx, DBT_JOB_RUN, "rerun runs").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    // 404 when the project has no such run.
    st.jobs.repo.get(ws, id, run).await?;
    let runs = crate::pipeline_run::PipelineRunRepo::new(st.projects.db());
    let old = runs
        .source(id, run)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::RunNotRerunnable))?;
    // A job run, a CI run or a backfill's own run is not repeated here.
    let Some(name) = old.pipeline.clone().filter(|_| old.backfill_id.is_none()) else {
        return Err(ApiError::Domain(DbtHttpError::RunNotRerunnable));
    };
    if matches!(old.status.as_str(), "queued" | "running") {
        return Err(ApiError::Domain(DbtHttpError::RunNotFinished));
    }
    let from_failed = req.from == DbtRerunFrom::Failed;
    if from_failed && old.status == "success" {
        return Err(ApiError::Domain(DbtHttpError::RunNotRerunnable));
    }
    let repo = PipelineRepo::new(st.projects.db());
    let env = old.environment;
    let pin = repo
        .envs(ws, id)
        .await?
        .into_iter()
        .find(|p| p.env.id == env)
        .ok_or(ApiError::Domain(DbtHttpError::PipelineNotFound))?;
    let stored = match pin.release_id {
        Some(r) => repo.get(r, &name).await?,
        None => None,
    };
    let Some(stored) = stored else {
        return Err(ApiError::Domain(DbtHttpError::PipelineNotDeployed));
    };
    // The failed steps are repeated only on the release that ran them.
    if from_failed && old.release_id != pin.release_id {
        return Err(ApiError::Domain(DbtHttpError::RetryUnavailable));
    }
    let spec = match (&stored.spec, stored.invalid()) {
        (Some(s), false) => s,
        _ => return Err(ApiError::Domain(DbtHttpError::PipelineInvalid)),
    };
    let request = DbtRunPipelineRequest {
        partition: old.partition.clone(),
        full_refresh: Some(req.full_refresh.unwrap_or(false)),
        vars: old.vars.clone().filter(|v| !v.is_null()),
        confirm: None,
    };
    let mut plan =
        crate::pipeline_run::plan(spec, &request, pin.env.deployment_type, chrono::Utc::now())?;
    crate::pipeline_run::allow_macros(&st.projects.db(), id, &plan).await?;
    if from_failed {
        let done = runs.succeeded_steps(run).await?;
        plan.steps.retain(|s| !done.contains(&s.step_id));
        if plan.steps.is_empty() {
            return Err(ApiError::Domain(DbtHttpError::RunNotRerunnable));
        }
    }
    if !st.jobs.enabled() {
        return Err(ApiError::Domain(DbtHttpError::NotConfigured));
    }
    let engine = st.jobs.engine_route(env, &name).await;
    let created = runs
        .create_on(
            engine.is_some(),
            id,
            env,
            &name,
            spec.on_overlap,
            &plan,
            crate::pipeline_run::RunBy::User(ctx.principal.user_id.0),
            Some(run),
            None,
        )
        .await?;
    let new = match created {
        Ok(new) => new,
        Err(crate::pipeline_run::Refused::Overlap) => {
            return Err(ApiError::Domain(DbtHttpError::PipelineOverlapSkipped))
        }
        Err(crate::pipeline_run::Refused::PartitionRunning) => {
            return Err(ApiError::Domain(DbtHttpError::PartitionRunning))
        }
        Err(crate::pipeline_run::Refused::AlreadyTriggered) => {
            return Err(ApiError::Domain(DbtHttpError::PartitionRunning))
        }
    };
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.pipeline.rerun",
        "dbt_run",
        Some(new.to_string()),
        serde_json::json!({
            "pipeline": name,
            "environment_id": env,
            "retry_of": run,
            "from": if from_failed { "failed" } else { "start" },
            "partition": plan.partition,
            "full_refresh": plan.full_refresh,
        }),
    ));
    match engine {
        Some(w) => st.jobs.engine_launch(w, env, &name, new).await,
        None => {
            let _ = st.jobs.tick().await;
        }
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(st.jobs.repo.get(ws, id, new).await?),
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/runs",
    summary = "List runs of every project in the workspace",
    description = "Newest queued first. One keyset page over pipeline and job runs, backfills and CI runs; the cursor is opaque. CI rows need `dbt:cr:read`: without it they are left out, not refused. `hidden.ci` counts the CI runs the filters left out. `progress` (nodes dbt reported as finished, over those it announced) is set only while a pipeline or job run is `running`. `model` matches runs whose stored results hold a model with that name. `triggered_by.asset` names the asset of an `asset` run. A run with a stored reason it is not going on is `waiting` (a full pool, or an upstream asset): its `waiting` object has the kind, the pool or asset key, `since` and, for a pool, the 1-based `position` in its queue. The environment access list is not applied to this read.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("project" = Option<Vec<Uuid>>, Query, description = "Repeat for several projects"),
        ("env" = Option<Vec<String>>, Query, description = "Environment names (not ids: names repeat across projects); repeat"),
        ("kind" = Option<Vec<DbtRunRowKind>>, Query, description = "Default `pipeline`, `job`, `backfill`; add `ci` to include CI runs"),
        ("pipeline" = Option<String>, Query, description = "Pipeline or job name"),
        ("model" = Option<String>, Query, description = "Runs that built a model with this `name` (or the last segment of its `unique_id`)"),
        ("status" = Option<Vec<DbtRunStatus>>, Query, description = "Repeat. `waiting` is a queued run that has a stored wait reason (full pool or upstream asset); `queued` then means queued with no reason yet"),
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
        (status = 400, description = "`invalid_cursor`, or a filter that cannot be read (an unknown `kind`, `triggered_by` or `status`, a `partition` that is not `YYYY-MM-DD`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_workspace_runs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtWorkspaceRunPage>> {
    need_to(&st, &ctx, DBT_RUN_READ, "list runs").await?;
    Ok(Json(crate::ws_runs::list(&st, &ctx, raw.as_deref()).await?))
}

/// Everything a plan and a create share: who may ask, the pipeline of the pinned release, the
/// request as it is signed, and what each day would do.
struct Prepared {
    env_type: DbtDeploymentType,
    release: Uuid,
    request: crate::backfill::Request,
    partitions: Vec<DbtPlanPartition>,
    now: chrono::DateTime<chrono::Utc>,
    spec: DbtPipelineSpec,
    project: egret_dbt_api::DbtProjectDto,
}

/// The models a backfill of `spec` builds: what the `select`/`exclude` of its build, run, seed and
/// snapshot steps pick in the manifest of the release `env` pins (`select_override` replaces every
/// `select`). `None` when there is no manifest to count in (or it cannot answer the selector):
/// the plan then says 0, as before. A step with no `select` is every model, as in dbt.
async fn count_backfill_models(
    st: &DbtState,
    ws: Uuid,
    project: &egret_dbt_api::DbtProjectDto,
    env: Uuid,
    spec: &DbtPipelineSpec,
    select_override: Option<&str>,
) -> DbtResult<Option<i32>> {
    let steps: Vec<(String, String)> = spec
        .steps
        .iter()
        .filter(|s| {
            matches!(
                s.step_type,
                DbtStepType::DbtBuild
                    | DbtStepType::DbtRun
                    | DbtStepType::DbtSeed
                    | DbtStepType::DbtSnapshot
            )
        })
        .map(|s| {
            let get = |k: &str| {
                s.params
                    .get(k)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            (
                select_override.map_or_else(|| get("select"), str::to_string),
                get("exclude"),
            )
        })
        .collect();
    if steps.is_empty() {
        return Ok(Some(0));
    }
    let src = match crate::selector_source::resolve(st, ws, project, None, Some(env)).await {
        Ok(src) => src,
        Err(ApiError::Domain(DbtHttpError::ManifestUnavailable)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let counted = tokio::task::spawn_blocking(move || {
        let m = crate::plan::parse_manifest(&src.manifest)
            .inspect_err(|e| {
                tracing::warn!(git_ref = %src.git_ref, error = %e, "backfill plan: the stored manifest does not parse");
            })
            .ok()?;
        let mut ids = std::collections::BTreeSet::new();
        for (select, exclude) in &steps {
            match crate::selector::select(&m, select, exclude) {
                Ok(picked) => ids.extend(picked.into_iter().map(|n| n.unique_id)),
                // The plan is still useful without the count.
                Err(_) => return None,
            }
        }
        Some(ids.len())
    })
    .await
    .map_err(|e| ApiError::from(egret_core::Error::Internal(e.into())))?;
    Ok(counted.map(|n| i32::try_from(n).unwrap_or(i32::MAX)))
}

#[allow(clippy::too_many_arguments)]
async fn prepare_backfill(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    name: &str,
    env: Uuid,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
    mode: DbtBackfillMode,
    select_override: Option<String>,
    full_refresh: Option<bool>,
    max_parallel: Option<i32>,
    what: &str,
) -> DbtResult<Prepared> {
    need_to(st, ctx, DBT_PIPELINE_BACKFILL, what).await?;
    need_to(st, ctx, DBT_JOB_RUN, what).await?;
    let ws = ctx.workspace_id.0;
    let project = st.projects.get(ws, id).await?;
    // Before anything that says which environments pin the pipeline: somebody the access list
    // leaves out learns nothing about it.
    crate::release_api::require_env_access(st, ctx, id, env, crate::env_access::Want::Request)
        .await?;
    let repo = PipelineRepo::new(st.projects.db());
    let pin = repo
        .envs(ws, id)
        .await?
        .into_iter()
        .find(|p| p.env.id == env)
        .ok_or(ApiError::Domain(DbtHttpError::PipelineNotFound))?;
    // A selector replaces what the file selects, so it needs what writing the file would.
    if let Some(sel) = &select_override {
        need_to(
            st,
            ctx,
            DBT_PIPELINE_MANAGE,
            "override the selector of a backfill",
        )
        .await?;
        crate::backfill::check_selector(sel)?;
    }
    let stored = match pin.release_id {
        Some(r) => repo.get(r, name).await?,
        None => None,
    };
    let runs = crate::pipeline_run::PipelineRunRepo::new(st.projects.db());
    let (Some(stored), Some(release)) = (stored, pin.release_id) else {
        return Err(ApiError::Domain(if runs.known(id, name).await? {
            DbtHttpError::PipelineNotDeployed
        } else {
            DbtHttpError::PipelineNotFound
        }));
    };
    let invalid = stored.invalid();
    let spec = match (stored.spec, invalid) {
        (Some(s), false) => s,
        _ => return Err(ApiError::Domain(DbtHttpError::PipelineInvalid)),
    };
    let Some(partition) = &spec.partition else {
        return Err(ApiError::Domain(DbtHttpError::PartitionNotSupported));
    };
    let max_parallel = max_parallel.unwrap_or(1).max(1);
    if max_parallel > crate::backfill::MAX_PARALLEL {
        return Err(ApiError::Domain(DbtHttpError::MaxParallelExceedsPool));
    }
    let now = chrono::Utc::now();
    let range = crate::backfill::days(from, to, partition, now)?;
    let partitions =
        crate::backfill::decide(&st.jobs.repo, env, &spec, release, mode, &range).await?;
    let request = crate::backfill::Request {
        project: id,
        pipeline: name.to_string(),
        env,
        release,
        user: ctx.principal.user_id.0,
        from,
        to,
        mode,
        select_override,
        full_refresh: full_refresh.unwrap_or(false),
        max_parallel,
    };
    Ok(Prepared {
        env_type: pin.env.deployment_type,
        release,
        request,
        partitions,
        now,
        spec: spec.clone(),
        project,
    })
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills/plan",
    summary = "Preview a backfill",
    description = "Nothing runs. For each day of the range: `build`, `skip` (`already_built`, `mode=missing` only: the day succeeded on this release) or `blocked` (`asset_not_ready`, `mode=missing` only: a `wait_asset` upstream is not published, named in `blocked_by`). `mode` defaults to `all`. Returns `plan_token`, an HMAC over the request (with `mode` filled in) and the decisions, valid 15 minutes and only for the caller who asked. `models_count` and `model_runs_*` are counted in the manifest of the release the environment pins (the selector of the build, run, seed and snapshot steps, or `select_override`; no `select` is every model) and are 0 while it has none; the estimate is not filled yet (`estimate_basis: none`). Needs `pipeline:backfill`, `dbt:job:run` and the environment's access list; `select_override` also needs `pipeline:manage`.",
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
        (status = 403, description = "Missing `dbt:read`, `pipeline:backfill` or `dbt:job:run`; `select_override` without `pipeline:manage`; the environment's access list leaves the caller out; or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`pipeline_not_deployed` or `pipeline_invalid`", body = ErrorBody),
        (status = 422, description = "`range_too_large`, `partition_invalid`, `partition_not_supported`, `max_parallel_exceeds_pool` or `select_override_invalid`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn plan_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    body: Result<Json<DbtBackfillPlanRequest>, JsonRejection>,
) -> DbtResult<Json<DbtBackfillPlan>> {
    // The permission comes before the body, so a caller who may not plan is told so first.
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "plan backfills").await?;
    let Json(req) = body.map_err(body_error)?;
    let prep = prepare_backfill(
        &st,
        &ctx,
        id,
        &name,
        req.env,
        req.from,
        req.to,
        req.mode,
        req.select_override.clone(),
        req.full_refresh,
        req.max_parallel,
        "plan backfills",
    )
    .await?;
    let Prepared {
        env_type,
        release,
        request,
        partitions,
        now,
        spec,
        project,
    } = prep;
    let max_parallel = request.max_parallel;
    let (build, skip, blocked) = crate::backfill::counts(&partitions);
    let models = count_backfill_models(
        &st,
        ctx.workspace_id.0,
        &project,
        request.env,
        &spec,
        request.select_override.as_deref(),
    )
    .await?
    .unwrap_or(0);
    let (plan_token, expires_at) = crate::backfill::sign(
        &st.plan_key,
        &request,
        &crate::backfill::state_digest(release, &partitions),
        now,
    );
    let production = env_type == DbtDeploymentType::Production;
    let mut warnings = Vec::new();
    if production {
        warnings.push(DbtPlanWarning {
            code: "prod_write".into(),
            message: "This backfill writes to production".into(),
        });
    }
    if request.full_refresh {
        warnings.push(DbtPlanWarning {
            code: "full_refresh".into(),
            message: "Every model is rebuilt from scratch".into(),
        });
    }
    Ok(Json(DbtBackfillPlan {
        plan_token,
        expires_at,
        release_id: release,
        summary: DbtBackfillPlanSummary {
            partitions_total: partitions.len() as i32,
            partitions_build: build,
            partitions_skip: skip,
            partitions_blocked: blocked,
            // Counted in the manifest of the pinned release; 0 until there is one.
            models_count: models,
            model_runs_total: models.saturating_mul(partitions.len() as i32),
            model_runs_build: models.saturating_mul(build),
            model_runs_skipped: models.saturating_mul(skip),
            model_runs_blocked: models.saturating_mul(blocked),
            estimate_s: None,
            estimate_runs: 0,
            max_parallel,
            estimate_basis: DbtEstimateBasis::None,
        },
        models: vec![],
        partitions,
        pool: None,
        needs_approval: production && build > 1,
        confirm_required: production,
        warnings,
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/pipelines/{name}/backfills",
    summary = "Start a backfill",
    description = "Needs the `plan_token` of a plan for the same request. Production: `confirm` equal to the pipeline name, and more than one partition to build waits for approval (`awaiting_approval`). A request without `mode` means `all`. If a partition was published (or built) since the plan, the token no longer matches and the answer is 409 `plan_stale`. A plan token starts one backfill: using it again, even after that backfill has finished, is 409 `plan_token_used`. Audited. With `select_override` only for callers who may manage pipelines; the DTO shows it only to those who may also run jobs. Runs are made per partition, at most `max_parallel` at a time, by the job runner; a `blocked` or `skipped` partition gets no run. If the environment moves to another release, the partitions not started are cancelled. Answers 503 `dbt_not_configured` when this process has no job executor.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Pipeline name"),
    ),
    request_body = DbtCreateBackfillRequest,
    responses(
        (status = 201, description = "Created: `awaiting_approval` or on its way", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing `dbt:read`, `pipeline:backfill` or `dbt:job:run`; `select_override` without `pipeline:manage`; the environment's access list leaves the caller out; or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pipeline_not_found`", body = ErrorBody),
        (status = 409, description = "`plan_expired`, `plan_stale`, `plan_token_used` or `backfill_overlap`", body = ErrorBody),
        (status = 422, description = "`plan_token_invalid`, `plan_mismatch`, `confirmation_required`, `range_too_large`, `max_parallel_exceeds_pool` or `nothing_to_build` (every partition of the range is skipped or blocked: no empty backfill is created)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: no job executor is configured on this server (`dbt.job_executor = none`)", body = ErrorBody),
    ),
)]
async fn create_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    body: Result<Json<DbtCreateBackfillRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtBackfillDto>)> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "start backfills").await?;
    let Json(req) = body.map_err(body_error)?;
    let prep = prepare_backfill(
        &st,
        &ctx,
        id,
        &name,
        req.env,
        req.from,
        req.to,
        req.mode,
        req.select_override.clone(),
        req.full_refresh,
        req.max_parallel,
        "start backfills",
    )
    .await?;
    if !st.jobs.enabled() {
        return Err(ApiError::Domain(DbtHttpError::NotConfigured));
    }
    // The token first: it says whether the caller is looking at what they were shown.
    crate::backfill::verify(
        &st.plan_key,
        &req.plan_token,
        &prep.request,
        &crate::backfill::state_digest(prep.release, &prep.partitions),
        prep.now,
    )
    .map_err(|e| ApiError::Domain(e.into()))?;
    let production = prep.env_type == DbtDeploymentType::Production;
    if production && req.confirm.as_deref() != Some(name.as_str()) {
        return Err(ApiError::Domain(DbtHttpError::ConfirmationRequired));
    }
    let (build, _, _) = crate::backfill::counts(&prep.partitions);
    if build == 0 {
        return Err(ApiError::Domain(DbtHttpError::NothingToBuild));
    }
    // Same rule as a production deployment of this size.
    let needed = crate::deploy_gate::required_approvals(0, true, production, Some(build as u32));
    let ws = ctx.workspace_id.0;
    let repo = crate::backfill_store::BackfillRepo::new(st.projects.db());
    let backfill = repo
        .create(
            ws,
            &crate::backfill_store::NewBackfill {
                project: id,
                env: req.env,
                pipeline: name.clone(),
                release: prep.release,
                from: req.from,
                to: req.to,
                mode: req.mode,
                select_override: prep.request.select_override.clone(),
                full_refresh: prep.request.full_refresh,
                max_parallel: prep.request.max_parallel,
                approvals_needed: needed,
                by: ctx.principal.user_id.0,
                // `verify` accepted the token above, so it has an id.
                plan_token: crate::backfill::token_id(&req.plan_token)
                    .ok_or(ApiError::Domain(DbtHttpError::PlanTokenInvalid))?,
                partitions: prep.partitions.clone(),
            },
        )
        .await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.create",
        backfill,
        serde_json::json!({
            "pipeline": name, "environment_id": req.env, "from": req.from, "to": req.to,
            "mode": req.mode, "partitions": prep.partitions.len(), "build": build,
            "full_refresh": prep.request.full_refresh,
            "select_override": prep.request.select_override.is_some(),
            "awaiting_approval": needed > 0,
        }),
    );
    let _ = st.jobs.tick().await;
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok((
        StatusCode::CREATED,
        Json(repo.get(ws, id, backfill, show).await?),
    ))
}

fn audit_backfill(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    action: &str,
    backfill: Uuid,
    detail: serde_json::Value,
) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_backfill",
        Some(backfill.to_string()),
        detail,
    ));
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills",
    summary = "List backfills of a project",
    description = "Newest first.",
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
    ),
)]
async fn list_backfills(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtBackfillPage>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read backfills").await?;
    let (mut pipeline, mut env, mut status, mut with, mut limit, mut cursor) =
        (None, None, Vec::new(), false, 25usize, None);
    for (k, v) in url::form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "pipeline" => pipeline = Some(v.into_owned()),
            "env" => {
                env =
                    Some(v.parse::<Uuid>().map_err(|_| {
                        ApiError::Domain(DbtHttpError::Validation("env is not an id"))
                    })?)
            }
            "status" => status.push(
                serde_json::from_value::<DbtBackfillStatus>(serde_json::Value::String(
                    v.into_owned(),
                ))
                .map_err(|_| ApiError::Domain(DbtHttpError::Validation("unknown status")))?,
            ),
            "include" => with = v == "partitions",
            "limit" => {
                limit = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or(ApiError::Domain(DbtHttpError::Validation(
                        "limit is 1 to 100",
                    )))?
            }
            "cursor" => {
                let bad = || ApiError::Domain(DbtHttpError::InvalidCursor);
                let (t, i) = v.split_once('_').ok_or_else(bad)?;
                let t = t
                    .parse::<i64>()
                    .ok()
                    .and_then(chrono::DateTime::from_timestamp_micros)
                    .ok_or_else(bad)?;
                cursor = Some((t, i.parse::<Uuid>().map_err(|_| bad())?));
            }
            _ => {}
        }
    }
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(
        crate::backfill_store::BackfillRepo::new(st.projects.db())
            .list(
                ws,
                id,
                pipeline.as_deref(),
                env,
                &status,
                with,
                limit,
                cursor,
                show,
            )
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}",
    summary = "Get a backfill",
    description = "With all its partitions. There is no stream: poll it every 3 seconds while it is active.",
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
    ),
)]
async fn get_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_RUN_READ, "read backfills").await?;
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(
        crate::backfill_store::BackfillRepo::new(st.projects.db())
            .get(ctx.workspace_id.0, id, backfill, show)
            .await?,
    ))
}

/// What pause, resume and rerun share: the backfill permission, the right to start runs where it
/// is meant to (rerun only), and the environment's access list.
async fn backfill_control(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    backfill: Uuid,
    what: &str,
    runs: bool,
) -> DbtResult<crate::backfill_store::BackfillRepo> {
    need_to(st, ctx, DBT_PIPELINE_BACKFILL, what).await?;
    if runs {
        need_to(st, ctx, DBT_JOB_RUN, what).await?;
    }
    let repo = crate::backfill_store::BackfillRepo::new(st.projects.db());
    let env = repo.env_of(ctx.workspace_id.0, id, backfill).await?;
    crate::release_api::require_env_access(st, ctx, id, env, crate::env_access::Want::Request)
        .await?;
    Ok(repo)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/pause",
    summary = "Pause a backfill",
    description = "Stops starting partitions; runs that are running finish. Pausing a paused backfill changes nothing. Needs `pipeline:backfill` and the right to request in the environment.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or pipeline:backfill; the environment's access list leaves the caller out; or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_not_active` or `backfill_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn pause_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    let repo = backfill_control(&st, &ctx, id, backfill, "pause backfills", false).await?;
    let ws = ctx.workspace_id.0;
    repo.pause(ws, id, backfill).await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.pause",
        backfill,
        serde_json::json!({}),
    );
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(repo.get(ws, id, backfill, show).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/resume",
    summary = "Resume a backfill",
    description = "Starts handing out partitions again. Resuming one that is not paused changes nothing. Needs `pipeline:backfill` and the right to request in the environment.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or pipeline:backfill; the environment's access list leaves the caller out; or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_not_active` or `backfill_awaiting_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn resume_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    let repo = backfill_control(&st, &ctx, id, backfill, "resume backfills", false).await?;
    let ws = ctx.workspace_id.0;
    repo.resume(ws, id, backfill).await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.resume",
        backfill,
        serde_json::json!({}),
    );
    let _ = st.jobs.tick().await;
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(repo.get(ws, id, backfill, show).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/cancel",
    summary = "Cancel a backfill",
    description = "Needs the same permission and the same place in the environment's access list as starting a backfill. Cancels the partitions not started. `include_running` also cancels the running ones. Also withdraws one that waits for approval.",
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
        (status = 403, description = "Missing dbt:read and pipeline:backfill, the environment's access list leaves the caller out, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_not_active`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn cancel_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtCancelBackfillRequest>, JsonRejection>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_PIPELINE_BACKFILL, "cancel backfills").await?;
    // Stopping a backfill takes the same place in the environment's access list as starting it.
    {
        let env = crate::backfill_store::BackfillRepo::new(st.projects.db())
            .env_of(ctx.workspace_id.0, id, backfill)
            .await?;
        crate::release_api::require_env_access(
            &st,
            &ctx,
            id,
            env,
            crate::env_access::Want::Request,
        )
        .await?;
    }
    let req = match body {
        Ok(Json(r)) => r,
        // An empty body is the default request.
        Err(JsonRejection::MissingJsonContentType(_)) => DbtCancelBackfillRequest::default(),
        Err(e) => return Err(body_error(e)),
    };
    let ws = ctx.workspace_id.0;
    let repo = crate::backfill_store::BackfillRepo::new(st.projects.db());
    repo.cancel(ws, id, backfill).await?;
    let include = req.include_running.unwrap_or(false);
    let mut cancelled = 0;
    for run in repo.open_runs(backfill, include).await? {
        if st.jobs.cancel(run).await.unwrap_or(false) {
            cancelled += 1;
        }
    }
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.cancel",
        backfill,
        serde_json::json!({"include_running": include, "runs_cancelled": cancelled}),
    );
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(repo.get(ws, id, backfill, show).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/approve",
    summary = "Approve a backfill",
    description = "Same rule as a production deployment: not the requester, and the approver must be allowed to approve in the environment. Audited.",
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
    ),
)]
async fn approve_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_DEPLOY, "approve backfills").await?;
    let ws = ctx.workspace_id.0;
    let repo = crate::backfill_store::BackfillRepo::new(st.projects.db());
    let env = repo.env_of(ws, id, backfill).await?;
    crate::release_api::require_env_access(&st, &ctx, id, env, crate::env_access::Want::Approve)
        .await?;
    let started = repo
        .approve(ws, id, backfill, ctx.principal.user_id.0)
        .await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.approve",
        backfill,
        serde_json::json!({"started": started}),
    );
    if started {
        let _ = st.jobs.tick().await;
    }
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(repo.get(ws, id, backfill, show).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/reject",
    summary = "Reject a backfill",
    description = "A reason of 1 to 1000 characters is required. Audited.",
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
    ),
)]
async fn reject_backfill(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRejectBackfillRequest>, JsonRejection>,
) -> DbtResult<Json<DbtBackfillDto>> {
    need_to(&st, &ctx, DBT_DEPLOY, "reject backfills").await?;
    let reason_required = || {
        ApiError::Domain(DbtHttpError::Validation(
            "A reason of 1 to 1000 characters is required to reject",
        ))
    };
    let Json(req) = body.map_err(|_| reason_required())?;
    let reason = req.reason.trim();
    if reason.is_empty() || reason.chars().count() > 1000 {
        return Err(reason_required());
    }
    let ws = ctx.workspace_id.0;
    let repo = crate::backfill_store::BackfillRepo::new(st.projects.db());
    let env = repo.env_of(ws, id, backfill).await?;
    crate::release_api::require_env_access(&st, &ctx, id, env, crate::env_access::Want::Approve)
        .await?;
    repo.reject(ws, id, backfill, ctx.principal.user_id.0, reason)
        .await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.reject",
        backfill,
        serde_json::json!({"reason_chars": reason.chars().count()}),
    );
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(repo.get(ws, id, backfill, show).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/partitions/{key}/rerun",
    summary = "Rerun one partition of a backfill",
    description = "Queues the partition again (also one that was cancelled before it started); a finished backfill goes back to `running`. The new run is made as the person who pressed rerun, not the backfill's creator; the audit entry names both (`run_as`, `backfill_created_by`). If the environment moved to another release since the plan, 409 `backfill_release_changed` and nothing is reopened. A partition whose run is going is 409 `partition_running`; a skipped or blocked one is 400 `validation`. Needs `pipeline:backfill`, `dbt:job:run` and the right to request in the environment.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
        ("key" = String, Path, description = "Partition key"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBackfillDto),
        (status = 400, description = "`validation`: a skipped or blocked partition has no run to repeat", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, pipeline:backfill or dbt:job:run; the environment's access list leaves the caller out; or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`partition_running`, `backfill_awaiting_approval`, `backfill_not_active` or `backfill_release_changed` (the environment moved to another release since the plan)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn rerun_backfill_partition(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill, key)): Path<(String, Uuid, Uuid, String)>,
) -> DbtResult<Json<DbtBackfillDto>> {
    let repo = backfill_control(&st, &ctx, id, backfill, "rerun backfill partitions", true).await?;
    let ws = ctx.workspace_id.0;
    let r = repo
        .rerun(ws, id, backfill, Some(&key), ctx.principal.user_id.0)
        .await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.rerun",
        backfill,
        serde_json::json!({"partition": key, "queued": r.queued,
            "run_as": ctx.principal.user_id.0, "backfill_created_by": r.created_by}),
    );
    let _ = st.jobs.tick().await;
    let show = crate::deploy_api::vars_visible(&st, &ctx).await;
    Ok(Json(repo.get(ws, id, backfill, show).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/backfills/{backfill}/rerun-failed",
    summary = "Rerun every failed partition of a backfill",
    description = "Queues again every partition whose run failed and answers how many. The new runs are made as the person who pressed rerun, not the backfill's creator; the audit entry names both (`run_as`, `backfill_created_by`). If the environment moved to another release since the plan, 409 `backfill_release_changed` and nothing is reopened. Needs `pipeline:backfill`, `dbt:job:run` and the right to request in the environment.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("backfill" = Uuid, Path, description = "Backfill id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRerunFailedResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, pipeline:backfill or dbt:job:run; the environment's access list leaves the caller out; or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`backfill_awaiting_approval`, `backfill_not_active` or `backfill_release_changed` (the environment moved to another release since the plan)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn rerun_backfill_failed(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, backfill)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRerunFailedResponse>> {
    let repo = backfill_control(
        &st,
        &ctx,
        id,
        backfill,
        "rerun failed backfill partitions",
        true,
    )
    .await?;
    let r = repo
        .rerun(
            ctx.workspace_id.0,
            id,
            backfill,
            None,
            ctx.principal.user_id.0,
        )
        .await?;
    audit_backfill(
        &st,
        &ctx,
        "dbt.backfill.rerun_failed",
        backfill,
        serde_json::json!({"queued": r.queued,
            "run_as": ctx.principal.user_id.0, "backfill_created_by": r.created_by}),
    );
    let _ = st.jobs.tick().await;
    Ok(Json(DbtRerunFailedResponse { queued: r.queued }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/pools",
    summary = "List pools",
    description = "Workspace pools by name with their slots, runs in use and runs waiting, by environment type (`production`, `staging`). Needs `dbt:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = DbtPoolList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_pools(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtPoolList>> {
    need_to(&st, &ctx, DBT_READ, "list pools").await?;
    let items = pools(&st).list(ctx.workspace_id.0).await?;
    Ok(Json(DbtPoolList { items }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/pools/{name}",
    summary = "Get a pool",
    description = "The pool with its slots, the runs in use and the runs waiting (counts). Needs `dbt:read`. `holders` (the runs that hold its slots) and `queue` (the runs waiting, in queue order) name runs, so they are sent only to a caller who also has `dbt:run:read`, like `GET /dbt/runs`; without it they are absent and only the counts are returned.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("name" = String, Path, description = "Pool name"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPoolDetail),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`pool_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, name)): Path<(String, String)>,
) -> DbtResult<Json<DbtPoolDetail>> {
    need_to(&st, &ctx, DBT_READ, "read pools").await?;
    let with_runs = match egret_core::authz::require(&*st.pdp, &ctx, DBT_RUN_READ).await {
        Ok(()) => true,
        Err(egret_core::Error::Forbidden) => false,
        Err(e) => return Err(e.into()),
    };
    match pools(&st)
        .detail(ctx.workspace_id.0, &name, with_runs)
        .await?
    {
        Some(d) => Ok(Json(d)),
        None => Err(ApiError::Domain(DbtHttpError::PoolNotFound)),
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/pools",
    summary = "Create a pool",
    description = "Needs `dbt:manage`. Audited as `dbt.pool.create`. `slots` is 1 to 256 for each type (`slots_invalid`).",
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
    ),
)]
async fn create_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    body: Result<Json<DbtCreatePoolRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPoolDto>)> {
    need_to(&st, &ctx, DBT_MANAGE, "create pools").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let made = pools(&st)
        .create(ws, ctx.principal.user_id.0, &req)
        .await?
        .map_err(pool_refused)?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.pool.create",
        "dbt_pool",
        Some(made.name.clone()),
        serde_json::json!({"name": made.name, "slots": made.slots}),
    ));
    Ok((StatusCode::CREATED, Json(made)))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/pools/{name}",
    summary = "Change a pool",
    description = "Needs `dbt:manage`. Lowering slots below the runs in use is allowed: they finish, new ones wait. Raising them lets waiting runs start at the next scheduler tick. A pipeline that names the pool keeps validating only while its `max_parallel` fits the new slots of each environment type that runs it (`max_parallel_exceeds_pool` is then raised when it is next saved or run, never on this call). Audited as `dbt.pool.update`.",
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
    ),
)]
async fn update_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, name)): Path<(String, String)>,
    body: Result<Json<DbtUpdatePoolRequest>, JsonRejection>,
) -> DbtResult<Json<DbtPoolDto>> {
    need_to(&st, &ctx, DBT_MANAGE, "change pools").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let (before, after) = pools(&st)
        .update(ws, &name, &req)
        .await?
        .map_err(pool_refused)?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.pool.update",
        "dbt_pool",
        Some(name.clone()),
        serde_json::json!({"name": name, "slots_before": before.slots,
            "slots_after": after.slots,
            "description_changed": req.description.is_some()}),
    ));
    // More slots: whatever waited may start now.
    let _ = st.jobs.tick().await;
    Ok(Json(after))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/pools/{name}",
    summary = "Delete a pool",
    description = "Needs `dbt:manage`. Audited as `dbt.pool.delete`. A pool that a pipeline of the pinned releases still names is refused with 409 `pool_in_use`, and the body lists those pipelines in `pipelines` (`project_id`, `name`).",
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
    ),
)]
async fn delete_pool(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, name)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_MANAGE, "delete pools").await?;
    let ws = ctx.workspace_id.0;
    pools(&st).delete(ws, &name).await?.map_err(pool_refused)?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt.pool.delete",
        "dbt_pool",
        Some(name.clone()),
        serde_json::json!({"name": name}),
    ));
    Ok(StatusCode::NO_CONTENT)
}

fn pools(st: &DbtState) -> crate::pool_store::PoolRepo {
    crate::pool_store::PoolRepo::new(st.projects.db())
}

/// The HTTP answer for a refused pool call.
fn pool_refused(r: crate::pool_store::PoolRefusal) -> crate::error::DbtApiError {
    use crate::pool_store::PoolRefusal as R;
    ApiError::Domain(match r {
        R::Exists => DbtHttpError::PoolExists,
        R::NotFound => DbtHttpError::PoolNotFound,
        R::SlotsInvalid => DbtHttpError::SlotsInvalid,
        R::NameInvalid => DbtHttpError::design(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
            "pool names are lower case letters, digits and _, starting with a letter (41 at most)",
            serde_json::json!({"field": "name"}),
        ),
        R::InUse(pipelines) => DbtHttpError::design(
            StatusCode::CONFLICT,
            egret_dbt_api::codes::POOL_IN_USE,
            "pipelines still use this pool",
            serde_json::json!({"pipelines": pipelines}),
        ),
    })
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
            "/ws/{workspace}/dbt/projects/{id}/pipelines/legacy-flows",
            get(legacy_flow_report),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/pipelines/legacy-flows/{flow}/export",
            post(legacy_flow_export),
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
            get(get_pool).patch(update_pool).delete(delete_pool),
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
        legacy_flow_report,
        legacy_flow_export,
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
        get_pool,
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
        AssetCondition,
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
        DbtLegacyReason,
        DbtLegacyFlow,
        DbtLegacyFlowReport,
        DbtLegacyFlowExport,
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
        DbtPoolDetail,
        DbtPoolQueueItem,
        DbtCreatePoolRequest,
        DbtUpdatePoolRequest,
    ))
)]
pub(crate) struct PipelineApi;

// ── Read, validate, convert (P4.4-B) ────────────────────────────────────────

fn bad(msg: &str) -> crate::error::DbtApiError {
    egret_core::Error::InvalidInput(msg.into()).into()
}

/// Exactly one of `spec` and `yaml` (400 otherwise).
fn one_of(spec: bool, yaml: bool) -> DbtResult<()> {
    if spec == yaml {
        return Err(bad("send exactly one of `spec` and `yaml`"));
    }
    Ok(())
}

#[derive(Debug, Default)]
struct ListQuery {
    env: Option<Uuid>,
    git_ref: Option<String>,
    q: Option<String>,
    statuses: Vec<DbtPipelineStatus>,
    trigger: Option<String>,
    limit: usize,
    cursor: Option<String>,
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

impl ListQuery {
    fn parse(raw: &str) -> DbtResult<Self> {
        let mut q = ListQuery {
            limit: 25,
            ..Default::default()
        };
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            match k.as_ref() {
                "env" => q.env = Some(v.parse().map_err(|_| bad("invalid env"))?),
                "ref" => q.git_ref = Some(v.into_owned()),
                "q" => q.q = Some(v.to_lowercase()).filter(|s| !s.is_empty()),
                "status" => q.statuses.push(
                    serde_json::from_value(serde_json::Value::String(v.into_owned()))
                        .map_err(|_| bad("invalid status"))?,
                ),
                "trigger" => match v.as_ref() {
                    "schedule" | "asset" => q.trigger = Some(v.into_owned()),
                    _ => return Err(bad("trigger is `schedule` or `asset`")),
                },
                "limit" => {
                    q.limit = v
                        .parse::<usize>()
                        .map_err(|_| bad("invalid limit"))?
                        .clamp(1, 100)
                }
                "cursor" => {
                    q.cursor = Some(unhex(&v).ok_or(ApiError::Domain(DbtHttpError::InvalidCursor))?)
                }
                _ => {}
            }
        }
        Ok(q)
    }
}

fn empty_page() -> DbtPipelinePage {
    DbtPipelinePage {
        items: vec![],
        next_cursor: None,
        summary: summary_of(&[], &Live::default()),
    }
}

/// What the list shows from the environment it was asked for: the pause and the partition strip of
/// each pipeline deployed there. Empty without `env`.
#[derive(Default)]
struct Live {
    paused: std::collections::HashSet<String>,
    strips: std::collections::HashMap<String, Vec<DbtPartitionCell>>,
}

/// The 14 newest partition keys of a pipeline, the default range of the partition grid.
fn strip_keys(part: &DbtPipelinePartition) -> Option<Vec<NaiveDate>> {
    let tz: chrono_tz::Tz = part.timezone.parse().ok()?;
    let to = chrono::Utc::now().with_timezone(&tz).date_naive();
    let from = to
        .checked_sub_signed(chrono::Duration::days(13))
        .unwrap_or(NaiveDate::MIN);
    crate::pipeline_state::keys(from, to, part.start).ok()
}

async fn list_state(st: &DbtState, at: &Resolved, stored: &[Stored]) -> DbtResult<Live> {
    let (Some(pin), true) = (at.env.as_ref(), deployed_in_env(at)) else {
        return Ok(Live::default());
    };
    let repo = crate::pipeline_state::PipelineStateRepo::new(st.projects.db());
    let mut live = Live {
        paused: repo.paused_in(pin.env.id).await?.into_keys().collect(),
        ..Live::default()
    };
    for s in stored.iter().filter(|s| !s.invalid()) {
        let Some(keys) = s
            .spec
            .as_ref()
            .and_then(|p| p.partition.as_ref())
            .and_then(strip_keys)
        else {
            continue;
        };
        let cells = repo
            .grid(pin.env.id, &s.name, &keys)
            .await?
            .into_iter()
            .map(|p| DbtPartitionCell {
                key: p.key,
                status: p.status,
            })
            .collect();
        live.strips.insert(s.name.clone(), cells);
    }
    Ok(live)
}

/// What needs attention. Failing and running pipelines arrive with the run PR; pauses and missing
/// partitions come from the environment the list was asked for, and are zero without one.
fn summary_of(items: &[DbtPipelineListItem], live: &Live) -> DbtPipelineSummary {
    let missing = items
        .iter()
        .map(|i| {
            i.partition_summary
                .iter()
                .rev()
                .take(7)
                .filter(|c| c.status == DbtPartitionStatus::Missing)
                .count() as i32
        })
        .sum();
    DbtPipelineSummary {
        failing: 0,
        running: 0,
        paused: items
            .iter()
            .filter(|i| live.paused.contains(&i.name))
            .count() as i32,
        missing_partitions_7d: missing,
        backfills_running: 0,
    }
}

fn trigger_infos(spec: &DbtPipelineSpec, live: bool) -> Vec<DbtPipelineTriggerInfo> {
    spec.triggers
        .iter()
        .map(|t| match t {
            DbtPipelineTrigger::Schedule { cron, timezone } => DbtPipelineTriggerInfo {
                kind: "schedule".into(),
                cron: Some(cron.clone()),
                timezone: Some(timezone.clone()),
                asset: None,
                next_run_at: live
                    .then(|| crate::deploy_store::next_run_at(Some(cron), Some(timezone)))
                    .flatten(),
            },
            DbtPipelineTrigger::Asset { asset, .. } => DbtPipelineTriggerInfo {
                kind: "asset".into(),
                cron: None,
                timezone: None,
                asset: asset.clone(),
                next_run_at: None,
            },
        })
        .collect()
}

/// Whether the release read is the one the requested environment pins.
fn deployed_in_env(at: &Resolved) -> bool {
    at.env
        .as_ref()
        .is_some_and(|e| e.release_id == Some(at.release_id))
}

fn item_of(
    at: &Resolved,
    s: &Stored,
    live: &Live,
    allowlist: &std::collections::HashMap<String, DbtPipelineIssue>,
) -> DbtPipelineListItem {
    let allow_issue = allowlist.get(&s.name);
    let status = if s.invalid() || allow_issue.is_some() {
        DbtPipelineStatus::Invalid
    } else if at.env.is_some() && !deployed_in_env(at) {
        DbtPipelineStatus::NotDeployed
    } else if live.paused.contains(&s.name) {
        DbtPipelineStatus::Paused
    } else {
        DbtPipelineStatus::Ok
    };
    let spec = s.spec.as_ref();
    DbtPipelineListItem {
        name: s.name.clone(),
        path: s.path.clone(),
        description: spec.and_then(|p| p.description.clone()),
        source: DbtPipelineSource {
            git_ref: at.git_ref.clone(),
            sha: at.sha.clone(),
        },
        triggers: spec
            .map(|p| trigger_infos(p, status == DbtPipelineStatus::Ok && deployed_in_env(at)))
            .unwrap_or_default(),
        partition: spec.and_then(|p| p.partition.clone()),
        pool: spec.and_then(|p| p.pool.clone()),
        status,
        release_id: (status != DbtPipelineStatus::NotDeployed).then_some(at.release_id),
        last_run: None,
        design: None,
        stage: None,
        partition_summary: live.strips.get(&s.name).cloned().unwrap_or_default(),
        error: s.errors.first().or(allow_issue).map(|e| DbtPipelineError {
            code: e.code.clone(),
            message: e.message.clone(),
        }),
    }
}

#[derive(FromRow)]
struct LastRunRow {
    pipeline_name: String,
    id: Uuid,
    status: String,
    finished_at: Option<DateTime<Utc>>,
    partition_key: Option<String>,
}

/// The newest run of each named pipeline in one environment, in one query for the whole list.
/// A run is scoped to the workspace, project and environment through the project join and the
/// environment id; `queued_at` is when the run was created, and `id` breaks ties so the same row
/// is chosen every time.
///
/// Each name is looked up with a LATERAL `LIMIT 1` over the index
/// `dbt_job_runs_pipeline_last_run` (0301), so the query reads one row per pipeline instead of
/// scanning and sorting every run of the environment.
async fn last_runs(
    db: &egret_metastore::Db,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
    names: &[String],
) -> DbtResult<std::collections::HashMap<String, DbtPipelineLastRun>> {
    if names.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<LastRunRow> = sqlx::query_as(
        "SELECT lr.pipeline_name, lr.id, lr.status, lr.finished_at, lr.partition_key \
         FROM dbt.projects p \
         JOIN unnest($4::text[]) AS n(name) ON true \
         CROSS JOIN LATERAL ( \
             SELECT r.pipeline_name, r.id, r.status, r.finished_at, r.partition_key \
             FROM dbt.job_runs r \
             WHERE r.project_id = p.id AND r.environment_id = $3 AND r.pipeline_name = n.name \
             ORDER BY r.queued_at DESC, r.id DESC \
             LIMIT 1 \
         ) lr \
         WHERE p.workspace_id = $1 AND p.id = $2",
    )
    .bind(ws)
    .bind(project)
    .bind(env)
    .bind(names)
    .fetch_all(&db.pool)
    .await
    .map_err(|e| ApiError::from(egret_core::Error::Internal(e.into())))?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.pipeline_name,
                DbtPipelineLastRun {
                    id: r.id,
                    status: crate::run_store::parse_status(&r.status),
                    finished_at: r.finished_at,
                    partition: r.partition_key,
                },
            )
        })
        .collect())
}

fn page_of(
    at: &Resolved,
    stored: &[Stored],
    q: &ListQuery,
    live: &Live,
    allowlist: &std::collections::HashMap<String, DbtPipelineIssue>,
) -> DbtPipelinePage {
    let all: Vec<DbtPipelineListItem> = stored
        .iter()
        .map(|s| item_of(at, s, live, allowlist))
        .collect();
    let summary = summary_of(&all, live);
    let mut rows: Vec<DbtPipelineListItem> = all
        .into_iter()
        .filter(|i| {
            q.q.as_ref()
                .is_none_or(|n| i.name.to_lowercase().contains(n))
        })
        .filter(|i| q.statuses.is_empty() || q.statuses.contains(&i.status))
        .filter(|i| {
            q.trigger
                .as_ref()
                .is_none_or(|k| i.triggers.iter().any(|t| &t.kind == k))
        })
        .filter(|i| {
            q.cursor
                .as_ref()
                .is_none_or(|c| i.name.as_str() > c.as_str())
        })
        .collect();
    let next_cursor = if rows.len() > q.limit {
        rows.truncate(q.limit);
        rows.last().map(|i| hex(&i.name))
    } else {
        None
    };
    DbtPipelinePage {
        items: rows,
        next_cursor,
        summary,
    }
}

fn detail_of(
    at: &Resolved,
    s: &Stored,
    envs: Vec<DbtPipelineEnvState>,
    env: Option<Uuid>,
) -> DbtPipelineDetail {
    // A file that does not parse has no spec: an empty one carries its name, and the findings in
    // `compiled.errors` say why. The source is still there to fix.
    let spec = s.spec.clone().unwrap_or_else(|| DbtPipelineSpec {
        name: s.name.clone(),
        description: None,
        partition: None,
        triggers: vec![],
        pool: None,
        on_overlap: DbtPipelineOverlap::Skip,
        retry: None,
        notify: None,
        inputs: vec![],
        steps: vec![],
    });
    let live = env
        .map(|e| {
            envs.iter()
                .any(|s| s.env.id == e && s.status == DbtPipelineStatus::Ok)
        })
        .unwrap_or(false);
    let triggers_status = spec
        .triggers
        .iter()
        .enumerate()
        .map(|(i, t)| DbtPipelineTriggerStatus {
            index: i as i32,
            next_run_at: match t {
                DbtPipelineTrigger::Schedule { cron, timezone } if live => {
                    crate::deploy_store::next_run_at(Some(cron), Some(timezone))
                }
                _ => None,
            },
            last_fired_at: None,
        })
        .collect();
    DbtPipelineDetail {
        name: s.name.clone(),
        path: s.path.clone(),
        git_ref: at.git_ref.clone(),
        sha: s.blob_sha.clone(),
        spec,
        has_comments: pipeline_spec::has_comments(&s.source_yaml),
        source_yaml: s.source_yaml.clone(),
        compiled: Some(DbtPipelineCompiled {
            release_id: at.release_id,
            compiled_at: s.created_at,
            flow_ref: None,
            errors: s.errors.clone(),
        }),
        envs,
        triggers_status,
        pool: None,
    }
}

fn validate_request(
    spec: Option<DbtPipelineSpec>,
    yaml: Option<&str>,
    declared_external: &std::collections::BTreeSet<String>,
) -> DbtValidatePipelineResponse {
    let empty = || DbtPipelineGraph {
        nodes: vec![],
        edges: vec![],
        parallel: false,
    };
    let spec = match (spec, yaml) {
        (Some(s), _) => s,
        (None, Some(y)) => match pipeline_spec::parse_yaml(y) {
            Ok(p) => p.spec,
            Err(issue) => {
                return DbtValidatePipelineResponse {
                    valid: false,
                    errors: vec![*issue],
                    warnings: vec![],
                    graph: empty(),
                    selector_matches: None,
                }
            }
        },
        (None, None) => unreachable!("one_of checked"),
    };
    let mut c = pipeline_spec::check_with_external(&spec, None, declared_external);
    // Selectors are counted against a manifest, which a ref gets from CI `parse`; none is read
    // here yet, so say so rather than show counts that are not there.
    if spec.steps.iter().any(|s| s.params.get("select").is_some()) {
        c.warnings.push(DbtPipelineIssue {
            path: String::new(),
            step_id: None,
            line: None,
            column: None,
            suggestion: None,
            code: egret_dbt_api::issue_codes::MANIFEST_UNAVAILABLE.into(),
            message: "selectors were not counted: no manifest is available for this ref".into(),
        });
    }
    DbtValidatePipelineResponse {
        valid: c.errors.is_empty(),
        errors: c.errors,
        warnings: c.warnings,
        graph: c.graph,
        selector_matches: None,
    }
}

fn convert_request(
    spec: Option<DbtPipelineSpec>,
    yaml: Option<&str>,
) -> DbtResult<DbtConvertPipelineResponse> {
    if let Some(spec) = spec {
        return Ok(DbtConvertPipelineResponse {
            yaml: Some(pipeline_spec::to_yaml(&spec)),
            spec: None,
            has_comments: false,
        });
    }
    let parsed = pipeline_spec::parse_yaml(yaml.unwrap_or_default()).map_err(|i| {
        let at = match (i.line, i.column) {
            (Some(l), Some(c)) => format!(" (line {l}, column {c})"),
            _ => String::new(),
        };
        ApiError::Domain(DbtHttpError::YamlSyntax(format!("{}{at}", i.message)))
    })?;
    Ok(DbtConvertPipelineResponse {
        yaml: None,
        spec: Some(parsed.spec),
        has_comments: parsed.has_comments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const Y: &str =
        "name: daily\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:x\n";

    #[test]
    fn one_of_wants_exactly_one() {
        assert!(one_of(true, false).is_ok());
        assert!(one_of(false, true).is_ok());
        assert!(one_of(true, true).is_err());
        assert!(one_of(false, false).is_err());
    }

    #[test]
    fn query_reads_repeats_clamps_and_rejects() {
        let q = ListQuery::parse("status=ok&status=invalid&trigger=asset&limit=999&q=Sal").unwrap();
        assert_eq!(q.statuses.len(), 2);
        assert_eq!(q.limit, 100);
        assert_eq!(q.q.as_deref(), Some("sal"));
        assert!(ListQuery::parse("status=nope").is_err());
        assert!(ListQuery::parse("trigger=cron").is_err());
        assert!(ListQuery::parse("env=x").is_err());
        let c = hex("daily_sales");
        assert_eq!(unhex(&c).as_deref(), Some("daily_sales"));
        assert!(ListQuery::parse("cursor=zz").is_err());
        assert_eq!(
            ListQuery::parse(&format!("cursor={c}"))
                .unwrap()
                .cursor
                .as_deref(),
            Some("daily_sales")
        );
    }

    #[test]
    fn validate_a_yaml_that_does_not_parse_is_a_finding_not_an_error() {
        let r = validate_request(None, Some("name: ["), &std::collections::BTreeSet::new());
        assert!(!r.valid);
        assert_eq!(r.errors[0].code, "yaml_syntax");
        assert!(r.graph.nodes.is_empty());
    }

    #[test]
    fn validate_warns_that_selectors_were_not_counted() {
        let r = validate_request(None, Some(Y), &std::collections::BTreeSet::new());
        assert!(r.valid, "{:?}", r.errors);
        assert!(r.warnings.iter().any(|w| w.code == "manifest_unavailable"));
        assert!(r.selector_matches.is_none());
        assert_eq!(r.graph.nodes.len(), 1);
    }

    #[test]
    fn convert_round_trips_and_names_the_yaml_error() {
        let to_spec = convert_request(None, Some(Y)).ok().unwrap();
        assert!(!to_spec.has_comments);
        let spec = to_spec.spec.unwrap();
        let back = convert_request(Some(spec), None).ok().unwrap();
        assert!(back.yaml.unwrap().starts_with("name: daily\n"));
        let e = convert_request(None, Some("name: [")).err().unwrap();
        assert!(matches!(e, ApiError::Domain(DbtHttpError::YamlSyntax(_))));
        let c = convert_request(None, Some(&format!("# hi\n{Y}")))
            .ok()
            .unwrap();
        assert!(c.has_comments);
    }

    #[tokio::test]
    async fn last_runs_query_is_scoped_to_the_workspace() {
        let url = egret_test_db::url()
            .await
            .expect("test database (DATABASE_URL)");
        let db = egret_metastore::Db::connect(&url, 5)
            .await
            .expect("connect");
        let tag = Uuid::new_v4().simple().to_string();
        let ws = Uuid::new_v4();
        sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
            .bind(ws)
            .bind(format!("lr-{tag}"))
            .execute(&db.pool)
            .await
            .unwrap();
        let database: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
             VALUES ($1, 'trino', '127.0.0.1', 8080, $2) RETURNING id",
        )
        .bind(format!("lr-db-{tag}"))
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let project: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
             VALUES ($1, 'Shop', 'https://example.test/r.git', $2, 'dev') RETURNING id",
        )
        .bind(ws)
        .bind(database)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let release: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
             VALUES ($1, 1, $2, '1.10', 'manual') RETURNING id",
        )
        .bind(project)
        .bind("a".repeat(40))
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let env: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
                 target_schema, dbt_version, run_as_principal, release_id) \
             VALUES ($1, 'prod', 'production', 'c', 's', '1.10', 'svc', $2) RETURNING id",
        )
        .bind(project)
        .bind(release)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, release_id, \
                 status, triggered_kind) \
             VALUES ($1, $2, 'daily', $3, 'success', 'user') RETURNING id",
        )
        .bind(project)
        .bind(env)
        .bind(release)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let names = vec!["daily".to_string()];
        let here = last_runs(&db, ws, project, env, &names).await.unwrap();
        assert_eq!(here.get("daily").map(|r| r.id), Some(run));
        let elsewhere = last_runs(&db, Uuid::new_v4(), project, env, &names)
            .await
            .unwrap();
        assert!(
            elsewhere.is_empty(),
            "a foreign workspace must not see this run"
        );
    }
}
