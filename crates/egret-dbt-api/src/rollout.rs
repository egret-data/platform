//! Wire types of Airflow deployments, DAG checks and tries.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{DbtDeploymentDetailDto, DbtDeploymentType, DbtUserRef};

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReleaseRef {
    pub id: Uuid,
    pub label: String,
}

/// A try that holds an environment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryRef {
    pub id: Uuid,
    pub dag_id: String,
    pub commit: String,
    /// `null` when the person no longer exists.
    pub started_by: Option<DbtUserRef>,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRolloutStepName {
    Checking,
    Pointing,
    Confirming,
    Starting,
    Returning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRolloutStepState {
    Running,
    Done,
    Failed,
}

/// Why a deployment to an Airflow environment failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRolloutFailureCode {
    DagsDoNotLoad,
    DagIdTaken,
    ArchiveFailed,
    ArchiveTooLarge,
    NotConfirmed,
    AirflowUnreachable,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRolloutFailure {
    pub code: DbtRolloutFailureCode,
    pub message: String,
}

/// One step of an Airflow deployment. A step that has not begun is not listed.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRolloutStep {
    pub step: DbtRolloutStepName,
    pub state: DbtRolloutStepState,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub code: Option<DbtRolloutFailureCode>,
    pub done: i32,
    pub total: i32,
    /// At most 5 DAG ids.
    pub waiting_for: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDagCheckState {
    Queued,
    Running,
    Passed,
    Failed,
    Errored,
}

/// Why a check is `errored`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDagCheckReason {
    ArchiveFailed,
    ArchiveTooLarge,
    CheckTimeout,
    CheckUnavailable,
    ResultTooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDagCheckErrorCode {
    ImportError,
    SerializationError,
    FileTimeout,
    DuplicateDagId,
    BadSchedule,
    VersioningOff,
    RerunOnLatest,
    ExecutorConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDagCheckWarningCode {
    NoOwner,
    NeedsConnection,
    NeedsVariable,
    DeferrableWarehouse,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDagCheckError {
    pub code: DbtDagCheckErrorCode,
    pub file: String,
    pub line: Option<i32>,
    pub dag_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDagCheckWarning {
    pub code: DbtDagCheckWarningCode,
    pub file: String,
    pub line: Option<i32>,
    pub dag_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDagTaskKind {
    Dbt,
    Sensor,
    Mail,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDagCheckTask {
    pub task_id: String,
    pub operator: String,
    pub group: Option<String>,
    pub kind: DbtDagTaskKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDagCheckDag {
    pub dag_id: String,
    pub file: String,
    pub schedule: Option<String>,
    pub owner: Option<String>,
    pub digest: String,
    pub tasks: Vec<DbtDagCheckTask>,
}

/// The DAG files of one commit, loaded and checked.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDagCheck {
    pub id: Uuid,
    pub commit: String,
    pub state: DbtDagCheckState,
    pub reason: Option<DbtDagCheckReason>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub seconds: Option<i64>,
    /// With `archive_failed`: the last lines of `dbt deps` or `dbt parse`.
    pub log_tail: Option<String>,
    pub errors: Vec<DbtDagCheckError>,
    pub warnings: Vec<DbtDagCheckWarning>,
    pub dags: Vec<DbtDagCheckDag>,
    /// More than 500 DAGs, 5,000 tasks or 200 problems.
    pub truncated: bool,
}

/// Exactly one of the two.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateDagCheckRequest {
    /// Its pushed tip is checked.
    pub branch: Option<String>,
    /// A full commit id (40 hex characters).
    pub commit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRolloutDagChange {
    New,
    Changed,
    None,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRolloutDagState {
    NotDeployed,
    Waiting,
    Loaded,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRolloutDagEnvironment {
    pub environment_id: Uuid,
    pub state: DbtRolloutDagState,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRolloutDag {
    pub dag_id: String,
    /// Against `previous_release`; `null` when there is nothing to compare with.
    pub change: Option<DbtRolloutDagChange>,
    pub environments: Vec<DbtRolloutDagEnvironment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRolloutCheck {
    pub id: Uuid,
    pub state: DbtDagCheckState,
    pub seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRolloutEnvironment {
    pub environment_id: Uuid,
    pub environment_name: String,
    pub deployment_type: DbtDeploymentType,
    /// The environment uses an Airflow instance.
    pub airflow: bool,
    /// What the environment runs; `null` when it has no release.
    pub release_now: Option<DbtReleaseRef>,
    /// `false` while Airflow has not confirmed `release_now`; `null` without Airflow.
    pub confirmed: Option<bool>,
    /// The newest deployment of this release here; `null` when it was never deployed here.
    pub deployment: Option<DbtDeploymentDetailDto>,
    /// The try that runs here now.
    #[serde(rename = "try")]
    pub running_try: Option<DbtTryRef>,
}

/// One release in every environment, and its DAGs.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRollout {
    pub release_id: Uuid,
    /// Who created the release; `null` when the person no longer exists.
    pub release_created_by: Option<DbtUserRef>,
    /// What `change` compares with.
    pub previous_release: Option<DbtReleaseRef>,
    /// `null` when the release was never checked.
    pub dag_check: Option<DbtRolloutCheck>,
    pub environments: Vec<DbtRolloutEnvironment>,
    pub dags: Vec<DbtRolloutDag>,
}

/// Why a try is not possible now.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryRefusal {
    pub code: String,
    pub message: String,
    #[schema(value_type = Option<Object>)]
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryOptions {
    pub allowed: bool,
    pub refusal: Option<DbtTryRefusal>,
    pub environment_name: String,
    pub release_now: Option<DbtReleaseRef>,
    /// Enabled dbt jobs with a schedule in this environment.
    pub scheduled_jobs: i64,
    /// DAGs of the project with a run in progress, at most 20.
    pub active_runs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateTryRequest {
    pub dag_check_id: Uuid,
    pub dag_id: String,
    pub branch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTryState {
    Loading,
    Running,
    Returning,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTryOutcome {
    Passed,
    RunFailed,
    NotLoaded,
    Stopped,
    TimeLimit,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTryReason {
    DagsDoNotLoad,
    NotConfirmed,
    AirflowUnreachable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTryLineName {
    Checking,
    Loading,
    Running,
    Returning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTryLineState {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

/// One of the four lines of a try, in the order `checking`, `loading`, `running`, `returning`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryLine {
    pub line: DbtTryLineName,
    pub state: DbtTryLineState,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub done: i32,
    pub total: i32,
    pub code: Option<DbtRolloutFailureCode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTryTaskState {
    NotStarted,
    Queued,
    Running,
    Success,
    Failed,
    Skipped,
    Retrying,
    UpstreamFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryTask {
    pub task_id: String,
    pub state: DbtTryTaskState,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub try_number: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryViewerCan {
    pub stop: bool,
}

/// One DAG of a commit run on an environment that is not production.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTry {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub environment_name: String,
    pub branch: String,
    pub commit: String,
    pub dag_id: String,
    pub state: DbtTryState,
    pub outcome: Option<DbtTryOutcome>,
    pub reason: Option<DbtTryReason>,
    pub started_by: Option<DbtUserRef>,
    pub stopped_by: Option<DbtUserRef>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// What the environment goes back to; `null`: it had no release.
    pub release_before: Option<DbtReleaseRef>,
    /// The way back waits for an instance that is stopped or blocked.
    pub waiting_for_instance: bool,
    pub confirm_until: Option<DateTime<Utc>>,
    pub run_until: Option<DateTime<Utc>>,
    pub lines: Vec<DbtTryLine>,
    pub tasks: Vec<DbtTryTask>,
    /// DAGs whose state was set back, at the end.
    pub restored: Vec<String>,
    pub viewer_can: DbtTryViewerCan,
}

/// Newest first, at most 50.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTryList {
    pub items: Vec<DbtTry>,
}
