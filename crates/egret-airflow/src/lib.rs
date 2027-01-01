//! Airflow that Egret installs and runs (design
//! `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md`).
//!
//! This is the API contract only. No instance can be created yet: the lists are empty, `options`
//! says what is missing, and every write answers `422 airflow_not_configured` once the caller
//! has passed the permission check, before anything is looked up by id or name.

mod routes_control;
mod routes_ws;
mod types;

use std::sync::Arc;

use axum::extract::FromRef;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_auth::session::SessionService;
use egret_core::http::ErrorBody;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;

pub use routes_control::router as control_router;
pub use routes_ws::router as workspace_router;
pub use types::*;

const READ: &str = "airflow:read";
const MANAGE: &str = "airflow:manage";
const DELETE: &str = "airflow:delete";

#[derive(Clone)]
pub struct AirflowState {
    pub sessions: SessionService,
    pub workspaces: WorkspaceRepo,
    pub authz: Authorizer,
    pub pdp: Arc<dyn egret_core::authz::Pdp>,
}

impl FromRef<AirflowState> for SessionService {
    fn from_ref(s: &AirflowState) -> Self {
        s.sessions.clone()
    }
}

impl FromRef<AirflowState> for WorkspaceRepo {
    fn from_ref(s: &AirflowState) -> Self {
        s.workspaces.clone()
    }
}

impl FromRef<AirflowState> for Authorizer {
    fn from_ref(s: &AirflowState) -> Self {
        s.authz.clone()
    }
}

/// An error of these routes: the shared `{ "error", "code" }` body.
#[derive(Debug)]
pub enum AirflowError {
    Core(egret_core::Error),
    Coded(AirflowErrorCode),
}

impl From<egret_core::Error> for AirflowError {
    fn from(e: egret_core::Error) -> Self {
        Self::Core(e)
    }
}

impl IntoResponse for AirflowError {
    fn into_response(self) -> Response {
        match self {
            Self::Core(e) => e.into_response(),
            Self::Coded(code) => (
                StatusCode::from(code),
                Json(ErrorBody {
                    error: code.message().to_string(),
                    code: Some(code.as_str().to_string()),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

/// What every write answers until an instance can be created.
const NOT_CONFIGURED: AirflowError = AirflowError::Coded(AirflowErrorCode::NotConfigured);

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        routes_control::list_instances,
        routes_control::options,
        routes_control::create_instance,
        routes_control::get_instance,
        routes_control::delete_instance,
        routes_control::stop_instance,
        routes_control::start_instance,
        routes_control::check_instance,
        routes_control::rotate_key,
        routes_ws::list_workspace_instances,
        routes_ws::map_environment,
    ),
    components(schemas(ErrorBody, AirflowErrorCode)),
    tags((name = "airflow", description = "Airflow instances Egret installs and runs"))
)]
struct AirflowApi;

/// This crate's part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    <AirflowApi as utoipa::OpenApi>::openapi()
}
