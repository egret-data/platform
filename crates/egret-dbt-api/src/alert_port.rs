//! The port between the alert runner and dbt (P4.5), so `egret-automation` and `egret-dbt` never
//! depend on each other: `egret-bin` implements it with `egret-dbt` and injects it into
//! `egret-automation` (the same shape as `DataApiEndpointPort`).
//!
//! A `dbt_alert` measures **the number of open incidents** in the watched environment; the usual
//! operator and threshold of the alert decide whether that number fires.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use egret_automation_api::DbtAlertCondition;
use uuid::Uuid;

/// Permissions an alert's owner needs on the workspace to create such an alert, and still needs
/// every time it runs.
pub const ALERT_DBT_READ: &str = "dbt:read";
pub const ALERT_DBT_RUN_READ: &str = "dbt:run:read";

/// One thing that is wrong right now.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DbtAlertIncident {
    /// Stable id of the thing (node `unique_id`, source id, pipeline name, `build_time`).
    pub key: String,
    /// One line for a human.
    pub title: String,
    /// Path in the app (starts with `/`); the runner makes it absolute.
    pub path: String,
    /// When it started, when known.
    pub since: Option<DateTime<Utc>>,
}

/// What a condition measures to right now.
#[derive(Debug, Clone, PartialEq)]
pub struct DbtAlertMeasure {
    /// The number of open incidents.
    pub value: f64,
    /// At most the first 50; `value` is the full count.
    pub incidents: Vec<DbtAlertIncident>,
    /// Environment name, for the message title (`[prod] ...`).
    pub environment: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbtAlertPortError {
    /// The project or the environment is not in this workspace (404 `project_not_found`).
    ProjectNotFound,
    /// The condition does not make sense (422 `dbt_condition_invalid`).
    Invalid(String),
    Internal(String),
}

impl std::fmt::Display for DbtAlertPortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProjectNotFound => f.write_str("project not found"),
            Self::Invalid(m) | Self::Internal(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for DbtAlertPortError {}

#[async_trait]
pub trait DbtAlertPort: Send + Sync {
    /// Save-time check: the project and environment belong to `workspace`. Returns warnings
    /// (a node or pipeline the pinned release does not have); they never block.
    async fn check(
        &self,
        workspace: Uuid,
        cond: &DbtAlertCondition,
    ) -> Result<Vec<String>, DbtAlertPortError>;

    /// Run-time measurement. Repeats the workspace check, so a project that moved or went away
    /// is `ProjectNotFound`, never someone else's data.
    async fn measure(
        &self,
        workspace: Uuid,
        cond: &DbtAlertCondition,
    ) -> Result<DbtAlertMeasure, DbtAlertPortError>;
}

/// The port of a process that has no dbt (tests of other features): every call fails.
pub struct NoDbtAlerts;

#[async_trait]
impl DbtAlertPort for NoDbtAlerts {
    async fn check(
        &self,
        _: Uuid,
        _: &DbtAlertCondition,
    ) -> Result<Vec<String>, DbtAlertPortError> {
        Err(DbtAlertPortError::Internal(
            "dbt alerts are not available".into(),
        ))
    }
    async fn measure(
        &self,
        _: Uuid,
        _: &DbtAlertCondition,
    ) -> Result<DbtAlertMeasure, DbtAlertPortError> {
        Err(DbtAlertPortError::Internal(
            "dbt alerts are not available".into(),
        ))
    }
}
