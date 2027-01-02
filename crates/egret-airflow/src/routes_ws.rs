//! `/api/ws/{workspace}/airflow…`, for the members of a workspace.

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequestParts, Path, RawPathParams, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use egret_audit::platform::action;
use egret_audit::AuditEvent;
use egret_auth::principal::AuthError;
use egret_core::http::ErrorBody;
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::audit::refused;
use crate::routes_control::body_of;
use crate::writes;
use crate::{
    audit_event, AirflowActor, AirflowError, AirflowInstance, AirflowMapEnvironment, AirflowState,
    AirflowWorkspaceEnvironment, AirflowWorkspaceInstance, AirflowWorkspaceInstanceList,
    AirflowWorkspaceMapping, NOT_CONFIGURED,
};

pub fn router() -> Router<AirflowState> {
    Router::new()
        .route("/ws/{workspace}/airflow", get(list_workspace_instances))
        .route(
            "/ws/{workspace}/airflow/environments/{env}",
            put(map_environment),
        )
}

/// A member of the path's workspace. Another workspace answers exactly like one that does not
/// exist. Instances serve dbt pipelines, so a member of a workspace without dbt is refused; the
/// switch is read here and not by a URL rule, which would answer before membership is known.
pub(crate) struct Member(WorkspaceContext);

impl FromRequestParts<AirflowState> for Member {
    type Rejection = AirflowError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AirflowState,
    ) -> Result<Self, Self::Rejection> {
        let params = RawPathParams::from_request_parts(parts, state)
            .await
            .map_err(|_| Error::NotFound("workspace".into()))?;
        let slug = params
            .iter()
            .find_map(|(k, v)| (k == "workspace").then(|| v.to_string()))
            .unwrap_or_default();
        let ctx = match WsContext::from_request_parts(parts, state).await {
            Ok(WsContext(ctx)) => ctx,
            Err(AuthError(Error::Forbidden)) => {
                return Err(Error::NotFound(format!("workspace: {slug}")).into())
            }
            Err(AuthError(e)) => return Err(e.into()),
        };
        if state
            .workspaces
            .disabled_features(ctx.workspace_id)
            .await?
            .contains("dbt")
        {
            return Err(Error::FeatureDisabled("dbt").into());
        }
        Ok(Self(ctx))
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/airflow",
    tag = "airflow",
    summary = "List the workspace's Airflow instances",
    params(("workspace" = String, Path, description = "Workspace slug")),
    responses(
        (status = 200, description = "State and mapping of each instance", body = AirflowWorkspaceInstanceList),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `dbt:environment:read`, or dbt is off", body = ErrorBody),
        (status = 404, description = "No such workspace", body = ErrorBody),
    )
)]
pub(crate) async fn list_workspace_instances(
    State(st): State<AirflowState>,
    Member(ctx): Member,
) -> Result<Json<AirflowWorkspaceInstanceList>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &ctx, "dbt:environment:read").await?;
    let workspace_id = ctx.workspace_id.0;
    // Which projects the caller may read. `dbt:read` is what lists them, for all of a workspace.
    let environments = match egret_core::authz::require(&*st.pdp, &ctx, "dbt:read").await {
        Ok(()) => st.store.workspace_environments(workspace_id).await?,
        Err(Error::Forbidden) => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let instances = st
        .store
        .list_of_workspace(workspace_id)
        .await?
        .into_iter()
        .map(|i| seen_by_member(i, &environments))
        .collect();
    Ok(Json(AirflowWorkspaceInstanceList {
        enabled: st.config.enabled,
        instances,
        environments,
    }))
}

/// An instance with those of `environments` that use it, and nothing about the cluster.
fn seen_by_member(
    i: AirflowInstance,
    environments: &[AirflowWorkspaceEnvironment],
) -> AirflowWorkspaceInstance {
    AirflowWorkspaceInstance {
        environments: environments
            .iter()
            .filter(|e| e.instance_id == Some(i.id))
            .map(|e| AirflowWorkspaceMapping {
                environment_id: e.environment_id,
                project_id: e.project_id,
            })
            .collect(),
        id: i.id,
        name: i.name,
        tier: i.tier,
        state: i.phase,
        reason: i.reason,
        version: i.version,
    }
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/airflow/environments/{env}",
    tag = "airflow",
    summary = "Map an environment to an Airflow instance, or unmap it",
    params(
        ("workspace" = String, Path, description = "Workspace slug"),
        ("env" = uuid::Uuid, Path, description = "dbt environment id"),
    ),
    request_body = AirflowMapEnvironment,
    responses(
        (status = 202, description = "The instance whose mapping changed", body = AirflowWorkspaceInstance),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 400, description = "Invalid `instance_id`; `details.field` names it", body = ErrorBody),
        (status = 403, description = "Without `dbt:read` or `dbt:environment:manage`, or dbt is off", body = ErrorBody),
        (status = 404, description = "No such workspace, environment or instance", body = ErrorBody),
        (status = 409, description = "`airflow_busy`: the instance is being deleted; `airflow_environment_mapped`: another environment of the project uses it; `airflow_safe_publish`: the environment has safe publish on; `airflow_pointer_held`: a deployment or a try is using the instance", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured` or `airflow_tier_mismatch`", body = ErrorBody),
    )
)]
pub(crate) async fn map_environment(
    State(st): State<AirflowState>,
    Member(ctx): Member,
    Path((_ws, env)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<AirflowWorkspaceInstance>), AirflowError> {
    // As every change of a dbt environment: the projects' read permission and this one.
    egret_core::authz::require(&*st.pdp, &ctx, "dbt:read").await?;
    egret_core::authz::require(&*st.pdp, &ctx, "dbt:environment:manage").await?;
    if !st.config.enabled {
        return Err(NOT_CONFIGURED);
    }
    let target = writes::mapping_request(&body_of(body)?)?;
    let workspace_id = ctx.workspace_id.0;
    let actor = AirflowActor::Person(&ctx.principal);
    let mapped = match st.store.map(workspace_id, env, target).await {
        Ok(mapped) => mapped,
        Err(e) => {
            // A coded refusal comes after the target was found in this workspace.
            if let (Some(code), Some(id)) = (e.code(), target) {
                if let Some(r) = st.store.get(id).await? {
                    let mut event = refused(
                        actor,
                        action::AIRFLOW_INSTANCE_MAP,
                        Some(workspace_id),
                        Some(id),
                        &r.instance.name,
                        code.as_str(),
                    );
                    if let AuditEvent::Mutation { detail, .. } = &mut event {
                        detail["environment_id"] = env.to_string().into();
                    }
                    st.audit.emit(event);
                }
            }
            return Err(e);
        }
    };
    for (action, id, name) in &mapped.changed {
        let mut event = audit_event(actor, action, Some(workspace_id), Some((*id, name)));
        if let AuditEvent::Mutation { detail, .. } = &mut event {
            detail["environment_id"] = env.to_string().into();
            detail["project_id"] = mapped.project_id.to_string().into();
        }
        st.audit.emit(event);
    }
    let environments = st.store.workspace_environments(workspace_id).await?;
    let instance = st
        .store
        .get(mapped.instance)
        .await?
        .ok_or_else(writes::no_instance)?
        .instance;
    Ok((
        StatusCode::ACCEPTED,
        Json(seen_by_member(instance, &environments)),
    ))
}
