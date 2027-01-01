//! `/api/control-plane/airflow…`, for the platform administrator.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_auth::principal::Auth;
use egret_core::http::ErrorBody;

use crate::{
    AirflowCreateInstance, AirflowDeleteInstance, AirflowError, AirflowInstance,
    AirflowInstanceDetail, AirflowInstanceList, AirflowKey, AirflowMissing, AirflowOptions,
    AirflowState, DELETE, MANAGE, NOT_CONFIGURED, READ,
};

/// `airflow.maxTaskPods` as the chart ships it.
const DEFAULT_MAX_TASK_PODS: i32 = 20;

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
        instances: Vec::new(),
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
    use AirflowMissing as M;
    Ok(Json(AirflowOptions {
        configured: false,
        missing: vec![
            M::Enabled,
            M::Namespaces,
            M::Image,
            M::DatabaseEgress,
            M::LogsEgress,
        ],
        namespaces: Vec::new(),
        max_task_pods: DEFAULT_MAX_TASK_PODS,
        database_mode: None,
        version: None,
    }))
}

#[utoipa::path(
    post,
    path = "/api/control-plane/airflow/instances",
    tag = "airflow",
    summary = "Create an Airflow instance",
    request_body = AirflowCreateInstance,
    responses(
        (status = 202, description = "Accepted", body = AirflowInstance),
        (status = 400, description = "Invalid `name` or `max_task_pods`; `details.field` names it", body = ErrorBody),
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
) -> Result<Json<AirflowInstance>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    Err(NOT_CONFIGURED)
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
) -> Result<Json<AirflowInstanceDetail>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, READ).await?;
    Err(egret_core::Error::NotFound("airflow instance".into()).into())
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
        (status = 409, description = "`airflow_busy`: a delete runs", body = ErrorBody),
        (status = 422, description = "`airflow_not_configured`", body = ErrorBody),
    )
)]
pub(crate) async fn delete_instance(
    State(st): State<AirflowState>,
    Auth(p): Auth,
) -> Result<Json<AirflowInstance>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, DELETE).await?;
    Err(NOT_CONFIGURED)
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
) -> Result<Json<AirflowInstance>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    Err(NOT_CONFIGURED)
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
) -> Result<Json<AirflowInstance>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    Err(NOT_CONFIGURED)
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
) -> Result<Json<AirflowInstance>, AirflowError> {
    egret_core::authz::require(&*st.pdp, &p, MANAGE).await?;
    Err(NOT_CONFIGURED)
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
