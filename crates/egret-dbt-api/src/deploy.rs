//! dbt Studio P3: deployment environments, jobs, runs, state and defer.
//!
//! Environments, jobs, runs, logs, artifacts, state and defer are implemented; none answers 501.
//! `null` in `last_run`, `next_run_at`, `state` and `defer` means there is nothing yet.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::pipeline::{
    DbtEnvRef, DbtFailingSince, DbtRerunState, DbtRunFailed, DbtRunInputs, DbtRunKind, DbtRunModel,
    DbtRunTrigger, DbtRunWaiting,
};

// ── Environments ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDeploymentType {
    Staging,
    /// At most one per project.
    Production,
}

/// The engine principal an environment's jobs run as. Egret creates one per environment,
/// `svc_dbt_<workspace>_<environment>`, with no groups: an admin grants it data rights in
/// Ranger/OPA under that name. Jobs never run as the person who created them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtRunAs {
    pub principal: String,
}

/// The newest state of an environment (a successful production-style run's manifest).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvironmentState {
    pub run_id: Uuid,
    pub at: DateTime<Utc>,
}

/// A deployment environment of a project. The development environment is the IDE session and is
/// not listed here.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvironmentDto {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    /// Always `deployment` today.
    pub kind: String,
    pub deployment_type: DbtDeploymentType,
    /// Branch, tag or SHA the jobs check out; `null` means the project's default branch.
    pub git_ref: Option<String>,
    pub target_catalog: String,
    pub target_schema: String,
    pub dbt_version: String,
    /// Non-secret variables, name to value. Secrets do not belong here (see `env_vars` rules).
    pub env_vars: BTreeMap<String, String>,
    /// Secret environment (G16): variable name to the NAME of a workspace secret. Runs get the
    /// value as `DBT_ENV_SECRET_<NAME>`. Only the secret's
    /// name is returned here, never its value; the value is not in a log, an error or an audit event.
    #[serde(default)]
    pub secret_env: BTreeMap<String, String>,
    pub run_as: DbtRunAs,
    pub job_count: i64,
    /// The release the environment's jobs run on; `null` until one is deployed (jobs then run
    /// on the branch head, `not pinned`).
    pub release_id: Option<Uuid>,
    pub promotion_policy: crate::release::DbtPromotionPolicy,
    /// Write-audit-publish state (P4.2).
    pub wap: DbtWapState,
    /// Scheduled pipelines of this environment run on the Workflows engine (R1.5). Off by default.
    #[serde(default)]
    pub engine_runtime: bool,
    /// `null` until a run has produced state (not available yet).
    pub state: Option<DbtEnvironmentState>,
    /// What the caller may do here; `null` when the route does not compute it (only the list and
    /// the single read do).
    #[serde(default)]
    pub viewer_can: Option<crate::deploy_gate::DbtEnvViewerCan>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// A redeploy schedule is set on this environment, on or off.
    #[serde(default)]
    pub has_redeploy_schedule: bool,
    /// Jobs that build models and will be stopped now that safe publish is on; only the
    /// safe-publish switch response fills it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wap_stopped_jobs: Vec<DbtWapStoppedJob>,
}

/// A job that builds models; when write-audit-publish is turned on for its environment, runs of
/// this job are stopped.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtWapStoppedJob {
    pub id: Uuid,
    pub name: String,
}

/// Whether the environment builds into `<schema>__r<release number>` and publishes views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtWapState {
    pub enabled: bool,
    /// The tables that lived in the published schema were moved into the first release schema.
    /// The first deployment of a WAP environment that is not adopted yet needs `confirm_adopt`.
    pub adopted: bool,
}

/// Body of `PUT .../environments/{env}/wap`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSetWapRequest {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateEnvironmentRequest {
    /// Lowercase letters, digits and `_`, starting with a letter, up to 32 characters.
    pub name: String,
    pub deployment_type: DbtDeploymentType,
    /// Defaults to the project's default branch.
    pub git_ref: Option<String>,
    pub target_catalog: String,
    pub target_schema: String,
    /// Defaults to the project's dbt version.
    pub dbt_version: Option<String>,
    /// Names matching `*_TOKEN`, `*_SECRET`, `*_PASSWORD` (any case) or starting with `EGRET_`
    /// are refused (400): secrets are not environment variables.
    pub env_vars: Option<BTreeMap<String, String>>,
    /// Variable name (`^[A-Z][A-Z0-9_]{0,63}$`, no `DBT_ENV_SECRET_` prefix) to the name of an
    /// existing workspace secret; at most 20. Needs the right to bind secrets (`secret:use`).
    /// An unknown secret is 422 `secret_not_found`.
    pub secret_env: Option<BTreeMap<String, String>>,
    /// Default: the principal egret creates for this environment. Setting it needs
    /// `dbt:environment:set_run_as`.
    pub run_as: Option<DbtRunAs>,
}

/// Every field is optional; absent fields are left unchanged. `env_vars` replaces the whole map.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtUpdateEnvironmentRequest {
    pub name: Option<String>,
    pub deployment_type: Option<DbtDeploymentType>,
    /// Replace the ref; to go back to the default branch send `clear_git_ref: true`.
    pub git_ref: Option<String>,
    pub clear_git_ref: Option<bool>,
    pub target_catalog: Option<String>,
    pub target_schema: Option<String>,
    pub dbt_version: Option<String>,
    pub env_vars: Option<BTreeMap<String, String>>,
    /// Replaces the whole map, like `env_vars`; `{}` clears it. Same rules as on create.
    pub secret_env: Option<BTreeMap<String, String>>,
    /// Needs `dbt:environment:set_run_as`, and must name a principal egret manages for this
    /// workspace (one of its environments' own principals).
    pub run_as: Option<DbtRunAs>,
    /// Switch the scheduled pipelines of this environment to the Workflows engine (or back).
    /// Needs `dbt:environment:manage`; the hidden flows follow within the reconciler's period.
    pub engine_runtime: Option<bool>,
}

// ── Jobs ────────────────────────────────────────────────────────────────────

/// What a job defers to: the newest state of an environment, or of another job's environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DbtDeferTo {
    Environment { id: Uuid },
    Job { id: Uuid },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtJobSchedule {
    /// Standard 5-field crontab, e.g. `0 6 * * *`.
    pub cron: String,
    /// IANA zone the crontab is evaluated in, e.g. `Asia/Ho_Chi_Minh`.
    pub timezone: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtOverlap {
    /// A new run is not started while one is active (`job_overlap_skipped`).
    Skip,
    /// A new run waits for the active one.
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtNotifyKind {
    Email,
    Webhook,
}

/// One notification target: an email address, or an `https` webhook URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtNotifyTarget {
    pub kind: DbtNotifyKind,
    pub target: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtJobNotifications {
    #[serde(default)]
    pub on_success: Vec<DbtNotifyTarget>,
    #[serde(default)]
    pub on_failure: Vec<DbtNotifyTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunStatus {
    Queued,
    /// Queued, and the run has a stored reason it has not started (`waiting` object: a full pool
    /// or an upstream asset). Only a read value and a `status` filter: the stored status stays
    /// `queued`, so a run never moves to `waiting` and back by a write.
    Waiting,
    Running,
    Success,
    Error,
    Cancelled,
    TimedOut,
}

/// The status of one step of a run. A step can end `skipped` (a `wait.*` step with `soft_fail`
/// that timed out, and the steps that depend on it); the run itself stays `success`. Not the run
/// enum: a run is never `skipped`, and a step is never `waiting` (that is a run-only read value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunStepStatus {
    Queued,
    Running,
    Success,
    Error,
    Cancelled,
    TimedOut,
    /// Not run, and not a failure: a `soft_fail` wait timed out, or an upstream step was skipped.
    Skipped,
}

impl DbtRunStepStatus {
    pub const ALL: [DbtRunStepStatus; 7] = [
        Self::Queued,
        Self::Running,
        Self::Success,
        Self::Error,
        Self::Cancelled,
        Self::TimedOut,
        Self::Skipped,
    ];

    /// The value stored in `dbt.job_run_steps.status`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Success => "success",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Skipped => "skipped",
        }
    }

    /// `None` for a name that is not a step status (`waiting` included).
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// The newest run of a job (`null` until the runner lands).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtJobLastRun {
    pub id: Uuid,
    pub status: DbtRunStatus,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtJobDto {
    pub id: Uuid,
    pub project_id: Uuid,
    pub environment_id: Uuid,
    pub name: String,
    pub enabled: bool,
    /// `dbt` commands without the leading `dbt`, run in order, e.g. `build --select tag:daily`.
    pub steps: Vec<String>,
    pub generate_docs: bool,
    pub defer_to: Option<DbtDeferTo>,
    pub timeout_s: i32,
    pub schedule: Option<DbtJobSchedule>,
    /// Whether the run-by-API trigger is on.
    pub api_trigger: bool,
    pub on_overlap: DbtOverlap,
    pub notifications: DbtJobNotifications,
    pub last_run: Option<DbtJobLastRun>,
    /// Next scheduled start in UTC; `null` for a job without a schedule, or a disabled one
    /// (and until the scheduler lands).
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateJobRequest {
    pub name: String,
    pub environment_id: Uuid,
    pub enabled: Option<bool>,
    /// 1 to 20 commands. Only `build`, `run`, `test`, `seed`, `snapshot`, `source freshness`
    /// and `compile`.
    pub steps: Vec<String>,
    pub generate_docs: Option<bool>,
    pub defer_to: Option<DbtDeferTo>,
    /// Seconds, 60 to 86400. Default 3600.
    pub timeout_s: Option<i32>,
    pub schedule: Option<DbtJobSchedule>,
    pub api_trigger: Option<bool>,
    /// Default `skip`.
    pub on_overlap: Option<DbtOverlap>,
    pub notifications: Option<DbtJobNotifications>,
}

/// Every field is optional; absent fields are left unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtUpdateJobRequest {
    pub name: Option<String>,
    pub environment_id: Option<Uuid>,
    pub enabled: Option<bool>,
    pub steps: Option<Vec<String>>,
    pub generate_docs: Option<bool>,
    pub defer_to: Option<DbtDeferTo>,
    pub clear_defer_to: Option<bool>,
    pub timeout_s: Option<i32>,
    pub schedule: Option<DbtJobSchedule>,
    pub clear_schedule: Option<bool>,
    pub api_trigger: Option<bool>,
    pub on_overlap: Option<DbtOverlap>,
    pub notifications: Option<DbtJobNotifications>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtValidateScheduleRequest {
    pub cron: String,
    pub timezone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtValidateScheduleResponse {
    pub valid: bool,
    /// Why it is not valid, for the field's error text.
    pub error: Option<String>,
    /// The next 5 start times in UTC; empty when not valid.
    pub next_fire_times: Vec<DateTime<Utc>>,
}

// ── Runs  ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTriggerKind {
    User,
    Schedule,
    Api,
    /// A pipeline trigger on an asset (P4.4).
    Asset,
    /// A child run of a backfill (P4.4).
    Backfill,
    /// A webhook-started pipeline run (P4.4).
    Webhook,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTriggeredBy {
    pub kind: DbtTriggerKind,
    /// Set when `kind` is `user`.
    pub user: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunStepDto {
    pub index: i32,
    /// The command as written in the job, e.g. `build --select tag:daily`.
    pub command: String,
    pub status: DbtRunStepStatus,
    /// The step is an invocation: its log is read the way an invocation's is.
    pub invocation_id: Option<Uuid>,
    /// P4.4: the pipeline step id; `null` for a job step.
    #[serde(default)]
    pub step_id: Option<String>,
    /// P4.4: the step type, e.g. `dbt.build`; `null` for a job step.
    #[serde(default)]
    pub step_type: Option<String>,
    /// P4.4: the step label.
    #[serde(default)]
    pub label: Option<String>,
    /// R1.5: what the step does (`dbt`, `sql`, `http`, `wait`, `script`, `notify`, `asset`);
    /// `null` for a job step.
    #[serde(default)]
    pub kind: Option<crate::DbtStepKind>,
    /// R1.5: how many times the engine ran the step (1 without a retry).
    #[serde(default = "one")]
    pub attempts: i32,
    /// G2: for a `wait_asset` step with a `condition`, which assets of it the environment has for
    /// the run's partition and which it lacks. Left out for every other step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_status: Option<crate::DbtConditionStatus>,
}

fn one() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunArtifactDto {
    /// `manifest.json`, `run_results.json`, `catalog.json`, `sources.json` or `index.html`.
    pub name: String,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunDto {
    pub id: Uuid,
    /// `null` for a pipeline run (P4.4).
    pub job_id: Option<Uuid>,
    pub environment_id: Uuid,
    pub status: DbtRunStatus,
    /// Commit the run checked out.
    pub git_sha: Option<String>,
    /// The release the run executed (pinned by its environment when it started); `null` when
    /// the environment had none.
    pub release_id: Option<Uuid>,
    pub triggered_by: DbtTriggeredBy,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Why the run ended in `error`, one line without paths or tracebacks.
    pub error: Option<String>,
    /// The run was not started because the job already had an active one (`on_overlap: skip`).
    pub overlap_skipped: bool,
    pub steps: Vec<DbtRunStepDto>,
    pub artifacts: Vec<DbtRunArtifactDto>,
    // P4.4 additions. All have defaults, so older clients keep working.
    #[serde(default)]
    pub kind: DbtRunKind,
    pub pipeline: Option<String>,
    /// `YYYY-MM-DD`.
    pub partition: Option<String>,
    pub backfill_id: Option<Uuid>,
    /// The run this one reruns.
    pub retry_of: Option<Uuid>,
    pub env: Option<DbtEnvRef>,
    /// Why a `queued` run waits (pool or asset).
    pub waiting: Option<DbtRunWaiting>,
    pub inputs: Option<DbtRunInputs>,
    /// Per-model results from `run_results.json`. Only on `GET .../runs/{run}`; `null` in lists.
    #[serde(default)]
    pub models: Option<Vec<DbtRunModel>>,
    /// Same as `triggered_by`, with the user's name and the asset. Prefer this one.
    #[serde(default)]
    pub trigger: Option<DbtRunTrigger>,
    /// The principal the run executed as.
    #[serde(default)]
    pub run_as: Option<String>,
    /// Set on a failed pipeline run that has failed since an earlier release.
    #[serde(default)]
    pub failing_since: Option<DbtFailingSince>,
    pub failed: Option<DbtRunFailed>,
    pub rerun: Option<DbtRerunState>,
}

/// One page of runs, newest first. Pass `next_cursor` as `cursor` for the next page.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunPage {
    pub items: Vec<DbtRunDto>,
    pub next_cursor: Option<String>,
}

/// Body of `POST .../jobs/{job}/run`. Both overrides need `dbt:job:manage`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtRunJobRequest {
    pub git_ref: Option<String>,
    pub steps: Option<Vec<String>>,
}

/// One line of a step log (`text/event-stream` with `?after=<seq>`, or a JSON page for a
/// finished run).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunLogLine {
    pub seq: u64,
    pub ts: DateTime<Utc>,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunLogPage {
    pub lines: Vec<DbtRunLogLine>,
    /// Last `seq` returned; pass it as `after`.
    pub last_seq: u64,
    /// The step has finished: no more lines will come.
    pub complete: bool,
}

/// `GET .../environments/{env}/state`: metadata of the manifest jobs defer to.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvironmentStateDto {
    pub environment_id: Uuid,
    pub run_id: Uuid,
    pub at: DateTime<Utc>,
    pub git_sha: Option<String>,
    pub size: i64,
}

// ── Session defer  ────────────────

/// Body of `POST .../session/defer`: defer the session's commands to an environment's state, or
/// `null` to stop deferring.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSessionDeferRequest {
    pub environment: Option<Uuid>,
}

/// What a session is deferring to, shown on [`crate::DbtSessionDto`].
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSessionDeferDto {
    pub environment: Uuid,
    pub state_run_id: Uuid,
    pub state_at: DateTime<Utc>,
}

#[cfg(test)]
mod step_status_tests {
    use super::*;

    #[test]
    fn a_step_status_names_skipped_and_never_waiting_and_a_run_status_never_skipped() {
        let names = |v: &[DbtRunStepStatus]| -> Vec<String> {
            v.iter()
                .map(|s| {
                    serde_json::to_value(s)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .collect()
        };
        assert_eq!(
            names(&DbtRunStepStatus::ALL),
            [
                "queued",
                "running",
                "success",
                "error",
                "cancelled",
                "timed_out",
                "skipped"
            ]
        );
        for n in DbtRunStepStatus::ALL {
            assert_eq!(DbtRunStepStatus::from_name(n.as_str()), Some(n));
        }
        assert_eq!(DbtRunStepStatus::from_name("waiting"), None);
        assert_eq!(DbtRunStepStatus::from_name(""), None);
        assert!(serde_json::from_str::<DbtRunStatus>("\"skipped\"").is_err());
        assert!(serde_json::from_str::<DbtRunStepStatus>("\"waiting\"").is_err());
    }
}
