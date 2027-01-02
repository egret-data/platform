//! `/api/control-plane/airflow…`, for the platform administrator.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_audit::platform::action;
use egret_audit::AuditEvent;
use egret_auth::principal::Auth;
use egret_core::http::ErrorBody;
use egret_core::Principal;
use serde_json::Value;
use uuid::Uuid;

use crate::audit::refused;
use crate::writes;
use crate::{
    audit_event, AirflowActor, AirflowCreateInstance, AirflowCreationStep, AirflowDatabaseMode,
    AirflowDeleteInstance, AirflowDesired, AirflowError, AirflowErrorCode, AirflowEvent,
    AirflowInstance, AirflowInstanceDetail, AirflowInstanceList, AirflowKey, AirflowMissing,
    AirflowOptions, AirflowPhase, AirflowState, DELETE, MANAGE, NOT_CONFIGURED, READ,
};

type Accepted = (StatusCode, Json<AirflowInstance>);

/// Audits a write to one instance, done or refused, and answers it.
async fn audited(
    st: &AirflowState,
    p: &Principal,
    action: &'static str,
    id: Uuid,
    done: Result<AirflowInstance, AirflowError>,
) -> Result<Accepted, AirflowError> {
    let actor = AirflowActor::Person(p);
    match done {
        Ok(i) => {
            st.audit.emit(audit_event(
                actor,
                action,
                i.workspace_id,
                Some((i.id, &i.name)),
            ));
            Ok((StatusCode::ACCEPTED, Json(i)))
        }
        Err(e) => {
            if let Some(reason) = e.refusal() {
                if let Some(r) = st.store.get(id).await? {
                    let i = r.instance;
                    st.audit.emit(refused(
                        actor,
                        action,
                        i.workspace_id,
                        Some(i.id),
                        &i.name,
                        reason,
                    ));
                }
            }
            Err(e)
        }
    }
}

/// Checked after the permission and before anything is looked up by id or name.
fn enabled(st: &AirflowState) -> Result<(), AirflowError> {
    if st.config.enabled {
        Ok(())
    } else {
        Err(NOT_CONFIGURED)
    }
}

pub(crate) fn body_of(body: Result<Json<Value>, JsonRejection>) -> Result<Value, AirflowError> {
    body.map(|Json(v)| v).map_err(|e| {
        egret_core::Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
    })
}

pub fn router() -> Router<AirflowState> {
    Router::new()
        .route(
            "/airflow/instances",
            get(list_instances).post(create_instance),
        )
        .route("/airflow/options", get(options))
        .route(
            "/airflow/instances/{id}",
            get(get_instance).delete(delete_instance),
        )
        .route("/airflow/instances/{id}/stop", post(stop_instance))
        .route("/airflow/instances/{id}/start", post(start_instance))
        .route("/airflow/instances/{id}/check", post(check_instance))
        .route("/airflow/keys/rotate", post(rotate_key))
}

#[utoipa::path(
    get,
    path = "/api/control-plane/airflow/instances",
    tag = "airflow",
    summary = "List Airflow instances",
    responses(
        (status = 200, description = "Every instance", body = AirflowInstanceList),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:read`", body = ErrorBody),
    )
)]
pub(crate) async fn list_instances(
    State(st): State<AirflowState>,
    Auth(p): Auth,
) -> Result<Json<AirflowInstanceList>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, READ).await?;
    Ok(Json(AirflowInstanceList {
        instances: st.store.list().await?,
    }))
}

#[utoipa::path(
    get,
    path = "/api/control-plane/airflow/options",
    tag = "airflow",
    summary = "What a new Airflow instance can be given",
    responses(
        (status = 200, description = "Free namespaces, limits and what is missing", body = AirflowOptions),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:read`", body = ErrorBody),
    )
)]
pub(crate) async fn options(
    State(st): State<AirflowState>,
    Auth(p): Auth,
) -> Result<Json<AirflowOptions>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, READ).await?;
    let config = &st.config;
    let missing = missing(config);
    let used = st.store.used_namespaces().await?;
    let mut namespaces: Vec<String> = Vec::new();
    for namespace in &config.namespaces {
        if !used.contains(namespace) && !namespaces.contains(namespace) {
            namespaces.push(namespace.clone());
        }
    }
    let database_mode = config.enabled.then(|| {
        if config.database.admin_url.is_empty() {
            AirflowDatabaseMode::Supplied
        } else {
            AirflowDatabaseMode::Managed
        }
    });
    Ok(Json(AirflowOptions {
        configured: missing.is_empty(),
        missing,
        namespaces,
        max_task_pods: config.max_task_pods,
        database_mode,
        // Nothing states the version of the configured image before it has run.
        version: None,
    }))
}

/// The Helm values without which no instance can be created.
fn missing(config: &egret_config::AirflowConfig) -> Vec<AirflowMissing> {
    use AirflowMissing as M;
    [
        (M::Enabled, !config.enabled),
        (M::Namespaces, config.namespaces.is_empty()),
        (M::Image, config.image.is_empty()),
        (M::DatabaseEgress, config.database.egress.is_empty()),
        (M::LogsEgress, config.logs.egress.is_empty()),
    ]
    .into_iter()
    .filter_map(|(value, absent)| absent.then_some(value))
    .collect()
}

#[utoipa::path(
    post,
    path = "/api/control-plane/airflow/instances",
    tag = "airflow",
    summary = "Create an Airflow instance",
    request_body = AirflowCreateInstance,
    responses(
        (status = 202, description = "Accepted", body = AirflowInstance),
        (status = 400, description = "An invalid value; `details.field` names it", body = ErrorBody),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:manage`", body = ErrorBody),
        (status = 404, description = "No such workspace", body = ErrorBody),
        (status = 409, description = "`airflow_tier_exists`, `airflow_name_in_use` or `airflow_namespace_in_use`", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured` or `airflow_namespace_not_listed`", body = ErrorBody),
    )
)]
pub(crate) async fn create_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Accepted, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    enabled(&st)?;
    let request = writes::create_request(&body_of(body)?, st.config.max_task_pods)?;
    let actor = AirflowActor::Person(&p);
    let (workspace_id, name) = (request.workspace_id, request.name.clone());
    let made = if st.config.namespaces.contains(&request.namespace) {
        st.store.create(&request).await
    } else {
        Err(AirflowError::Coded(AirflowErrorCode::NamespaceNotListed))
    };
    match made {
        Ok(instance) => {
            st.audit.emit(audit_event(
                actor,
                action::AIRFLOW_INSTANCE_CREATE,
                Some(workspace_id),
                Some((instance.id, &instance.name)),
            ));
            Ok((StatusCode::ACCEPTED, Json(instance)))
        }
        Err(e) => {
            if let Some(code) = e.code() {
                st.audit.emit(refused(
                    actor,
                    action::AIRFLOW_INSTANCE_CREATE,
                    Some(workspace_id),
                    None,
                    &name,
                    code.as_str(),
                ));
            }
            Err(e)
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/control-plane/airflow/instances/{id}",
    tag = "airflow",
    summary = "Read one Airflow instance",
    params(("id" = uuid::Uuid, Path, description = "Instance id")),
    responses(
        (status = 200, description = "State, checks, events and keys", body = AirflowInstanceDetail),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:read`", body = ErrorBody),
        (status = 404, description = "No such instance", body = ErrorBody),
    )
)]
pub(crate) async fn get_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<AirflowInstanceDetail>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, READ).await?;
    let record = st
        .store
        .get(id)
        .await?
        .ok_or_else(|| egret_core::Error::NotFound("airflow instance".into()))?;
    let events = st.store.events(id).await?;
    let creation_step = creation_step(record.has_run, record.instance.phase, &events);
    Ok(Json(AirflowInstanceDetail {
        creation_step,
        running_task_pods: record.running_task_pods,
        namespace_gone: record.namespace_gone,
        // The commands and values come from the reconciler's checks.
        fix: None,
        components: st.store.components(id).await?,
        checks: st.store.checks(id).await?,
        environments: st.store.environments(id).await?,
        keys: st.store.keys(id).await?,
        events,
        instance: record.instance,
    }))
}

/// Before the first run: the step the instance is at, or else the last one it was at.
fn creation_step(
    has_run: bool,
    phase: AirflowPhase,
    events: &[AirflowEvent],
) -> Option<AirflowCreationStep> {
    let step = |phase| match phase {
        AirflowPhase::Waiting => Some(AirflowCreationStep::Waiting),
        AirflowPhase::Checking => Some(AirflowCreationStep::Checking),
        AirflowPhase::Installing => Some(AirflowCreationStep::Installing),
        AirflowPhase::Migrating => Some(AirflowCreationStep::Migrating),
        AirflowPhase::Starting => Some(AirflowCreationStep::Starting),
        _ => None,
    };
    if has_run {
        return None;
    }
    step(phase).or_else(|| events.iter().find_map(|e| step(e.phase)))
}

#[utoipa::path(
    delete,
    path = "/api/control-plane/airflow/instances/{id}",
    tag = "airflow",
    summary = "Delete an Airflow instance",
    params(("id" = uuid::Uuid, Path, description = "Instance id")),
    request_body = AirflowDeleteInstance,
    responses(
        (status = 202, description = "Accepted", body = AirflowInstance),
        (status = 400, description = "`confirm_name` missing with `delete_data` or not the name, or `cluster_already_removed` while the namespace is there; `details.field` names it", body = ErrorBody),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:delete`", body = ErrorBody),
        (status = 404, description = "No such instance", body = ErrorBody),
        (status = 409, description = "`airflow_busy`: a delete runs; `airflow_pointer_held`: a deployment or a try is using the instance", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured`", body = ErrorBody),
    )
)]
pub(crate) async fn delete_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
    Path(id): Path<Uuid>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Accepted, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, DELETE).await?;
    enabled(&st)?;
    let request = writes::delete_request(&body_of(body)?)?;
    match st.store.remove(id, &request).await {
        Ok(i) => {
            let mut event = audit_event(
                AirflowActor::Person(&p),
                action::AIRFLOW_INSTANCE_DELETE,
                i.workspace_id,
                Some((i.id, &i.name)),
            );
            if let AuditEvent::Mutation { detail, .. } = &mut event {
                detail["delete_data"] = request.delete_data.into();
                detail["cluster_already_removed"] = request.cluster_already_removed.into();
            }
            st.audit.emit(event);
            Ok((StatusCode::ACCEPTED, Json(i)))
        }
        Err(e) => audited(&st, &p, action::AIRFLOW_INSTANCE_DELETE, id, Err(e)).await,
    }
}

#[utoipa::path(
    post,
    path = "/api/control-plane/airflow/instances/{id}/stop",
    tag = "airflow",
    summary = "Stop an Airflow instance",
    params(("id" = uuid::Uuid, Path, description = "Instance id")),
    responses(
        (status = 202, description = "Accepted", body = AirflowInstance),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:manage`", body = ErrorBody),
        (status = 404, description = "No such instance", body = ErrorBody),
        (status = 409, description = "`airflow_busy`: a delete runs", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured`", body = ErrorBody),
    )
)]
pub(crate) async fn stop_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
    Path(id): Path<Uuid>,
) -> Result<Accepted, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    enabled(&st)?;
    let done = st.store.want(id, Some(AirflowDesired::Stopped)).await;
    audited(&st, &p, action::AIRFLOW_INSTANCE_STOP, id, done).await
}

#[utoipa::path(
    post,
    path = "/api/control-plane/airflow/instances/{id}/start",
    tag = "airflow",
    summary = "Start a stopped Airflow instance",
    params(("id" = uuid::Uuid, Path, description = "Instance id")),
    responses(
        (status = 202, description = "Accepted", body = AirflowInstance),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:manage`", body = ErrorBody),
        (status = 404, description = "No such instance", body = ErrorBody),
        (status = 409, description = "`airflow_busy`: a delete runs", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured`", body = ErrorBody),
    )
)]
pub(crate) async fn start_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
    Path(id): Path<Uuid>,
) -> Result<Accepted, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    enabled(&st)?;
    let done = st.store.want(id, Some(AirflowDesired::Running)).await;
    audited(&st, &p, action::AIRFLOW_INSTANCE_START, id, done).await
}

#[utoipa::path(
    post,
    path = "/api/control-plane/airflow/instances/{id}/check",
    tag = "airflow",
    summary = "Check an Airflow instance again",
    params(("id" = uuid::Uuid, Path, description = "Instance id")),
    responses(
        (status = 202, description = "Accepted", body = AirflowInstance),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:manage`", body = ErrorBody),
        (status = 404, description = "No such instance", body = ErrorBody),
        (status = 409, description = "`airflow_busy`: a delete runs", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured`", body = ErrorBody),
    )
)]
pub(crate) async fn check_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
    Path(id): Path<Uuid>,
) -> Result<Accepted, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    enabled(&st)?;
    let done = st.store.want(id, None).await;
    audited(&st, &p, action::AIRFLOW_INSTANCE_CHECK, id, done).await
}

#[utoipa::path(
    post,
    path = "/api/control-plane/airflow/keys/rotate",
    tag = "airflow",
    summary = "Rotate Egret's key for the Airflow API",
    responses(
        (status = 202, description = "Accepted", body = AirflowKey),
        (status = 401, description = "Not signed in", body = ErrorBody),
        (status = 403, description = "Without `airflow:manage`", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured`", body = ErrorBody),
    )
)]
pub(crate) async fn rotate_key(
    State(st): State<AirflowState>,
    Auth(p): Auth,
) -> Result<Json<AirflowKey>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    Err(NOT_CONFIGURED)
}
