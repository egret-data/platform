//! The shapes of the Airflow API. No shape has a free-text field about a failure: a sentence is
//! built from a code, so a raw error cannot be put into a response.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// The `code` of an Airflow error body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub enum AirflowErrorCode {
    #[serde(rename = "airflow_tier_exists")]
    TierExists,
    #[serde(rename = "airflow_name_in_use")]
    NameInUse,
    #[serde(rename = "airflow_namespace_in_use")]
    NamespaceInUse,
    #[serde(rename = "airflow_environment_mapped")]
    EnvironmentMapped,
    #[serde(rename = "airflow_instance_exists")]
    InstanceExists,
    #[serde(rename = "airflow_busy")]
    Busy,
    #[serde(rename = "airflow_not_configured")]
    NotConfigured,
    #[serde(rename = "airflow_namespace_not_listed")]
    NamespaceNotListed,
    #[serde(rename = "airflow_tier_mismatch")]
    TierMismatch,
    #[serde(rename = "airflow_safe_publish")]
    SafePublish,
    #[serde(rename = "airflow_pointer_held")]
    PointerHeld,
}

impl AirflowErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TierExists => "airflow_tier_exists",
            Self::NameInUse => "airflow_name_in_use",
            Self::NamespaceInUse => "airflow_namespace_in_use",
            Self::EnvironmentMapped => "airflow_environment_mapped",
            Self::InstanceExists => "airflow_instance_exists",
            Self::Busy => "airflow_busy",
            Self::NotConfigured => "airflow_not_configured",
            Self::NamespaceNotListed => "airflow_namespace_not_listed",
            Self::TierMismatch => "airflow_tier_mismatch",
            Self::SafePublish => "airflow_safe_publish",
            Self::PointerHeld => "airflow_pointer_held",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::TierExists => "the workspace already has an Airflow instance of this tier",
            Self::NameInUse => "an Airflow instance with this name exists",
            Self::NamespaceInUse => "the namespace holds another Airflow instance",
            Self::EnvironmentMapped => "the environment uses an Airflow instance, unmap it first",
            Self::InstanceExists => "the workspace still has an Airflow instance",
            Self::Busy => "the Airflow instance is being deleted",
            Self::NotConfigured => "Airflow is not configured",
            Self::NamespaceNotListed => "the namespace is not one Airflow may use",
            Self::TierMismatch => "the environment's type does not match the instance's tier",
            Self::SafePublish => "an environment with safe publish cannot use Airflow",
            Self::PointerHeld => "a deployment or a try is using this Airflow instance",
        }
    }
}

impl From<AirflowErrorCode> for StatusCode {
    fn from(code: AirflowErrorCode) -> Self {
        use AirflowErrorCode as C;
        match code {
            C::NotConfigured | C::NamespaceNotListed | C::TierMismatch => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            _ => StatusCode::CONFLICT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowTier {
    Production,
    NonProduction,
}

/// What was last asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowDesired {
    Running,
    Stopped,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowPhase {
    Waiting,
    Checking,
    Installing,
    Migrating,
    Starting,
    Running,
    Degraded,
    Stopping,
    Stopped,
    Blocked,
    Deleting,
    Deleted,
}

/// Why an instance is `blocked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowReason {
    Namespace,
    AdmissionPolicy,
    NetworkPolicy,
    DatabaseAccess,
    DatabaseUnreachable,
    Keys,
    LogStore,
    Image,
    Migration,
    Quota,
}

impl AirflowReason {
    /// The fixed sentence shown for this reason.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Namespace => "The namespace is not as Airflow needs it.",
            Self::AdmissionPolicy => "The cluster does not enforce the rule for task pods.",
            Self::NetworkPolicy => "The network rules do not hold.",
            Self::DatabaseAccess => "The database role can do more than it may.",
            Self::DatabaseUnreachable => "The database cannot be reached.",
            Self::Keys => "The instance's keys are not as they should be.",
            Self::LogStore => "The log store credential can do more, or less, than it should.",
            Self::Image => "The Airflow image cannot be run.",
            Self::Migration => "The database migration failed.",
            Self::Quota => "The namespace's quota does not leave room.",
        }
    }
}

/// An instance as the platform administrator sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowInstance {
    pub id: Uuid,
    pub name: String,
    /// Null once the instance is deleted and its workspace has gone.
    pub workspace_id: Option<Uuid>,
    pub workspace_name: String,
    pub tier: AirflowTier,
    pub namespace: String,
    pub desired: AirflowDesired,
    pub delete_data: bool,
    /// Task pods that may run at the same time.
    pub max_task_pods: i32,
    pub phase: AirflowPhase,
    pub reason: Option<AirflowReason>,
    /// The fixed sentence for `reason`.
    pub detail: Option<String>,
    pub phase_since: DateTime<Utc>,
    /// The Airflow version it runs; null before the first start.
    pub version: Option<String>,
    pub generation: i64,
    pub observed_generation: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowInstanceList {
    pub instances: Vec<AirflowInstance>,
}

/// How far an instance has come while being created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowCreationStep {
    Waiting,
    Checking,
    Installing,
    Migrating,
    Starting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowComponentName {
    ApiServer,
    Scheduler,
    DagProcessor,
    Triggerer,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowComponent {
    pub component: AirflowComponentName,
    pub ready: bool,
    /// Pods the component should have; null when not known.
    pub replicas: Option<i32>,
    /// Pods of it that are ready; null when not known.
    pub ready_replicas: Option<i32>,
}

/// One wall of the instance (design §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowCheckName {
    Namespace,
    Network,
    Database,
    Keys,
    Logs,
    ApiAccess,
    TaskPods,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowCheckState {
    Passed,
    Failed,
    NotChecked,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowCheck {
    pub check: AirflowCheckName,
    pub state: AirflowCheckState,
    /// When the check last ran; null if it never did.
    pub checked_at: Option<DateTime<Utc>>,
}

/// What the administrator can do about a `blocked` instance. At most one of the two is set.
#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowFix {
    /// A command to run, as it is.
    pub command: Option<String>,
    /// A value to set, such as a Helm value.
    pub value: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowEvent {
    pub at: DateTime<Utc>,
    pub phase: AirflowPhase,
    pub reason: Option<AirflowReason>,
    /// A fixed sentence for the phase and reason.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowKeyPurpose {
    ExecSigning,
    Fernet,
    ApiSecret,
    DbPassword,
    LogStore,
    /// Egret's own key for the Airflow API.
    AirflowApi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowKeyState {
    Next,
    Active,
    Retired,
}

/// A key without its material.
#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowKey {
    pub purpose: AirflowKeyPurpose,
    pub kid: String,
    pub state: AirflowKeyState,
    pub created_at: DateTime<Utc>,
}

/// An environment that uses the instance.
#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowMappedEnvironment {
    pub environment_id: Uuid,
    pub environment_name: String,
    pub project_id: Uuid,
    pub project_name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowInstanceDetail {
    pub instance: AirflowInstance,
    /// The step it is at, or stopped at, before it has first run; null otherwise.
    pub creation_step: Option<AirflowCreationStep>,
    /// Task pods running now; null when not known.
    pub running_task_pods: Option<i32>,
    /// The namespace, or Egret's role in it, is gone. Only then may a delete carry
    /// `cluster_already_removed`.
    pub namespace_gone: bool,
    /// Set only while `blocked`; `instance.reason` says why.
    pub fix: Option<AirflowFix>,
    pub components: Vec<AirflowComponent>,
    pub checks: Vec<AirflowCheck>,
    pub environments: Vec<AirflowMappedEnvironment>,
    /// Newest first, at most 200.
    pub events: Vec<AirflowEvent>,
    pub keys: Vec<AirflowKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowDatabaseMode {
    /// Egret creates the database and role.
    Managed,
    /// The operator does.
    Supplied,
}

/// Something the operator still has to set in the Helm values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowMissing {
    /// `airflow.enabled`
    Enabled,
    /// `airflow.namespaces`
    Namespaces,
    /// `airflow.image`
    Image,
    /// `airflow.database.egress`
    DatabaseEgress,
    /// `airflow.logs.egress`
    LogsEgress,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowOptions {
    /// Whether an instance can be created; if not, `missing` says why.
    pub configured: bool,
    pub missing: Vec<AirflowMissing>,
    /// The listed namespaces no instance uses.
    pub namespaces: Vec<String>,
    /// The most task pods at the same time an instance may be given.
    pub max_task_pods: i32,
    pub database_mode: Option<AirflowDatabaseMode>,
    /// The Airflow version a new instance gets.
    pub version: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AirflowCreateInstance {
    /// Lower case letters, digits and inner hyphens, at most 40.
    pub name: String,
    pub workspace_id: Uuid,
    pub tier: AirflowTier,
    pub namespace: String,
    pub max_task_pods: i32,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AirflowDeleteInstance {
    /// The instance's name, typed by the person. Required with `delete_data`, optional
    /// without, and checked whenever it is sent.
    #[serde(default)]
    pub confirm_name: Option<String>,
    /// Also delete the run history and logs.
    #[serde(default)]
    pub delete_data: bool,
    /// The person states that the cluster objects are already gone. Refused unless the
    /// instance's `namespace_gone` is true.
    #[serde(default)]
    pub cluster_already_removed: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AirflowMapEnvironment {
    /// The instance the environment is to use; null unmaps it.
    pub instance_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowWorkspaceMapping {
    pub environment_id: Uuid,
    pub project_id: Uuid,
}

/// An instance as a member of its workspace sees it: nothing about the cluster.
#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowWorkspaceInstance {
    pub id: Uuid,
    pub name: String,
    pub tier: AirflowTier,
    pub state: AirflowPhase,
    pub reason: Option<AirflowReason>,
    pub version: Option<String>,
    pub environments: Vec<AirflowWorkspaceMapping>,
}

/// The type of a dbt environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AirflowDeploymentType {
    Staging,
    Production,
}

/// An environment of a project the caller may read, mapped or not.
#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowWorkspaceEnvironment {
    pub environment_id: Uuid,
    pub environment_name: String,
    pub deployment_type: AirflowDeploymentType,
    pub project_id: Uuid,
    pub project_name: String,
    /// The instance it uses; null when it uses none.
    pub instance_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AirflowWorkspaceInstanceList {
    /// Whether the operator has switched Airflow on.
    pub enabled: bool,
    pub instances: Vec<AirflowWorkspaceInstance>,
    /// Only those of projects the caller may read.
    pub environments: Vec<AirflowWorkspaceEnvironment>,
}
