//! P4.3-C wire types: who may deploy to an environment, and the deploy gate. The gate reuses the
//! requirement shape of the merge gate (`DbtGateRequirement`), so one component can show both.

use crate::review::{DbtGateNextStep, DbtGateRequirement};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtAccessPrincipalKind {
    User,
    Role,
    Group,
}

/// One row of the access list of an environment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvAccessItem {
    pub principal_kind: DbtAccessPrincipalKind,
    /// A user's id, or the name of a role or group.
    pub principal_id: String,
    /// What to show: a user's name (else the email), or the role or group name.
    pub principal_name: String,
    pub can_request: bool,
    pub can_approve: bool,
    pub can_rollback: bool,
}

/// `GET .../environments/{env}/access`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvAccess {
    pub environment_id: Uuid,
    /// `false` when the list is empty: everyone with `dbt:deploy` may deploy here.
    pub restricted: bool,
    pub items: Vec<DbtEnvAccessItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvAccessPut {
    pub principal_kind: DbtAccessPrincipalKind,
    pub principal_id: String,
    #[serde(default)]
    pub can_request: bool,
    #[serde(default)]
    pub can_approve: bool,
    #[serde(default)]
    pub can_rollback: bool,
}

/// Body of `PUT .../environments/{env}/access`: replaces the whole list. An empty list lifts the
/// restriction.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPutEnvAccessRequest {
    pub items: Vec<DbtEnvAccessPut>,
}

/// What the caller may do in one environment, by the permission and the access list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvViewerCan {
    pub request: bool,
    pub approve: bool,
    pub rollback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDeployGateKind {
    Promote,
    Rollback,
    /// Runs the environment's current release again through write-audit-publish.
    Redeploy,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeployGateViewer {
    pub can_request: bool,
    /// Why the Deploy button is off for this caller, when it is.
    pub why_not: Option<String>,
}

/// The deploy gate of one release in one environment. The same function answers it and refuses
/// `POST .../deployments`, so the screen and the server cannot disagree.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeployGate {
    pub release_id: Uuid,
    pub environment_id: Uuid,
    pub kind: DbtDeployGateKind,
    pub evaluated_at: DateTime<Utc>,
    pub can_deploy: bool,
    pub next_step: Option<DbtGateNextStep>,
    /// Fixed order; `unmet` and `blocked` first.
    pub requirements: Vec<DbtGateRequirement>,
    pub viewer: DbtDeployGateViewer,
}
