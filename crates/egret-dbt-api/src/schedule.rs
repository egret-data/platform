//! dbt Studio: "Run again on a schedule" on an environment with write-audit-publish.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRedeployCadence {
    Daily,
    Weekly,
    Hourly,
}

/// What the schedule is doing now (the screen's states; `empty` is `schedule: null`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRedeployScheduleState {
    /// Switched off by the person who set it.
    Off,
    /// On and waiting for the next run.
    Scheduled,
    /// On, but the policy needs an approval for this release and form.
    WaitingApproval,
    /// Paused because the owner can no longer deploy here; someone may take it over.
    Paused,
    /// A run of the schedule is in progress.
    Running,
    /// The last run failed; the next run still comes at its time.
    Failed,
}

/// Body of `PUT .../environments/{env}/redeploy-schedule`: daily, weekly or hourly at a local
/// time. `hour` is 0-23 for daily/weekly; `weekday` is 0 (Sunday) to 6 for weekly; an hourly
/// schedule runs at `minute` of every hour.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRedeployScheduleRequest {
    pub cadence: DbtRedeployCadence,
    pub hour: Option<u8>,
    pub minute: u8,
    pub weekday: Option<u8>,
    pub timezone: String,
    pub enabled: bool,
}

/// Body of `POST .../redeploy-schedule/approve`: the release and timing the approver was shown.
/// The approval is refused (`schedule_changed`) when either is no longer the current one.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRedeployApproveRequest {
    pub release_id: Uuid,
    pub cadence: DbtRedeployCadence,
    pub hour: Option<u8>,
    pub minute: u8,
    pub weekday: Option<u8>,
    pub timezone: String,
}

/// The schedule of an environment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRedeployScheduleDto {
    pub environment_id: Uuid,
    pub enabled: bool,
    pub cadence: DbtRedeployCadence,
    pub hour: Option<u8>,
    pub minute: u8,
    pub weekday: Option<u8>,
    pub timezone: String,
    /// When the next run is due; `null` when off, paused or waiting for approval.
    pub next_run_at: Option<DateTime<Utc>>,
    pub state: DbtRedeployScheduleState,
    pub last_run_at: Option<DateTime<Utc>>,
    /// `running`, `ok`, `failed`, `refused` or `skipped`; `null` before the first run.
    pub last_status: Option<String>,
    pub last_message: Option<String>,
    pub last_deployment_id: Option<Uuid>,
    /// Failed runs in a row; at 3 or more the screen says so.
    pub consecutive_failures: i32,
    pub owner: Option<Uuid>,
    pub owner_name: Option<String>,
    /// Plain reason while `state` is `paused`.
    pub paused_reason: Option<String>,
    /// Whether the promotion policy currently requires an approval for a run.
    pub needs_approval: bool,
    pub required_approvals: i32,
    /// Distinct approvals recorded for the current form and release.
    pub approvals: i32,
    pub approved_release_id: Option<Uuid>,
    /// The environment's current release, which an approval would be for.
    pub release_id: Option<Uuid>,
    /// Whether somebody who may deploy can take the schedule over: it is paused, or its owner
    /// can no longer deploy here.
    #[serde(default)]
    pub take_over_open: bool,
    /// True after an earlier approval lapsed (release change, edit or stricter policy):
    /// the screen and the notice say "Needs approval again".
    pub approval_lapsed: bool,
}

/// The environment's schedule and the facts the form shows before it is saved.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRedeployScheduleView {
    /// `null` when the environment has no schedule yet.
    pub schedule: Option<DbtRedeployScheduleDto>,
    /// Duration in seconds of the last deployment build of this environment, when one finished.
    pub last_build_seconds: Option<i64>,
}
