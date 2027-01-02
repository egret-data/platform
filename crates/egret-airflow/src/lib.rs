//! Airflow that Egret installs and runs (design
//! `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md`).
//!
//! The reads answer from the store, and `options` says what the operator still has to set. The
//! writes record what is wanted and audit it; nothing here touches the cluster. Rotating
//! Egret's own key is not there yet.

mod audit;
mod client;
mod database;
mod internal;
mod keys;
mod logs;
pub mod manifests;
pub mod probe;
pub mod reconcile;
mod routes_control;
mod routes_ws;
mod store;
mod types;
mod writes;

use std::sync::Arc;

use axum::extract::FromRef;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_auth::session::SessionService;
use egret_core::http::ErrorBody;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;

pub use audit::{audit_event, AirflowActor};
pub use client::{ApiClient, ApiError, ComponentHealth, Health, InstanceService, Version};
pub use database::{
    check_database, instance_database_name, scram_verifier, supplied_keep_command, DatabaseCheck,
    DatabaseError, DatabaseFinding, ManagedDatabases, RoleLogin, CONNECTION_LIMIT,
};
pub use internal::{internal_router, INTERNAL_PORT};
pub use keys::{
    ApiToken, InstanceKeys, KeyError, KeyStore, Operation, ReadExtra, SigningKey, TokenRequest,
};
pub use logs::{LogCredential, LogError, LogStore, LogStoreCheck};
pub use routes_control::router as control_router;
pub use routes_ws::router as workspace_router;
pub use store::AirflowStore;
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
    pub store: AirflowStore,
    /// The operator's `[airflow]` settings, from the Helm values.
    pub config: Arc<egret_config::AirflowConfig>,
    pub audit: egret_audit::AuditSink,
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
    /// A code whose usual sentence would not say what is in the way.
    Refused(AirflowErrorCode, &'static str),
    /// A deployment or a try holds the pointer: 409 with `details.holder`.
    Held(Option<String>),
    /// A value of the request is not valid: 400 like the product's other validation errors,
    /// with `details.field` naming it.
    Invalid {
        field: &'static str,
        message: &'static str,
    },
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
            Self::Invalid { field, message } => {
                let error = egret_core::Error::InvalidInput(format!("{field}: {message}"));
                (
                    error.status_code(),
                    Json(ErrorBody {
                        error: error.to_string(),
                        code: None,
                        details: Some(serde_json::json!({ "field": field })),
                    }),
                )
                    .into_response()
            }
            Self::Coded(code) => coded(code, code.message()),
            Self::Refused(code, message) => coded(code, message),
            Self::Held(holder) => {
                let code = AirflowErrorCode::PointerHeld;
                (
                    StatusCode::from(code),
                    Json(ErrorBody {
                        error: code.message().to_string(),
                        code: Some(code.as_str().to_string()),
                        details: holder.map(|h| serde_json::json!({ "holder": h })),
                    }),
                )
                    .into_response()
            }
        }
    }
}

fn coded(code: AirflowErrorCode, message: &str) -> Response {
    (
        StatusCode::from(code),
        Json(ErrorBody {
            error: message.to_string(),
            code: Some(code.as_str().to_string()),
            details: None,
        }),
    )
        .into_response()
}

impl AirflowError {
    /// What the audit log says a write to an instance was refused for: the code, or the value
    /// that was not accepted.
    fn refusal(&self) -> Option<&'static str> {
        match self {
            Self::Invalid { field, .. } => Some(field),
            _ => self.code().map(AirflowErrorCode::as_str),
        }
    }

    fn code(&self) -> Option<AirflowErrorCode> {
        match self {
            Self::Coded(code) | Self::Refused(code, _) => Some(*code),
            Self::Held(_) => Some(AirflowErrorCode::PointerHeld),
            Self::Core(_) | Self::Invalid { .. } => None,
        }
    }
}

/// What every write answers while Airflow is not enabled, and key rotation for now.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invalid_input_is_a_400_that_names_the_field() {
        let response = AirflowError::Invalid {
            field: "max_task_pods",
            message: "must be between 1 and 20",
        }
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).expect("json"),
            serde_json::json!({
                "error": "invalid input: max_task_pods: must be between 1 and 20",
                "details": { "field": "max_task_pods" },
            })
        );
    }
}
