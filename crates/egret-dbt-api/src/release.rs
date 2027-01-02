//! dbt Studio P4.1: releases, deployments (promote / rollback with approval), promotion policy
//! and the Home inbox.
//!
//! The routes are implemented; the shapes below are the contract the frontend client is built from. A release is immutable; a
//! deployment pins a release to an environment. See `drafts/p4.1-api-contract.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{DbtRolloutFailure, DbtRolloutStep, DbtTryRef};

use crate::planning::DbtPlanningIssueRef;

// ── Releases ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtReleaseSource {
    /// Created when CI on the default branch went green (P4.2).
    Ci,
    /// Created by hand with `POST .../releases` (P4.1).
    Manual,
}

/// An environment that currently runs a release.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReleaseEnvRef {
    pub environment_id: Uuid,
    pub name: String,
}

/// One immutable release of a project: a commit, the manifest `dbt parse` produced for it and the
/// tooling it was built with.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReleaseDto {
    pub id: Uuid,
    /// Per-project sequence number, increasing: `43` is `r43`.
    pub number: i32,
    /// Display label, `r<number>`.
    pub label: String,
    pub sha: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
    pub dbt_version: String,
    pub image_digest: Option<String>,
    /// The manifest saved at creation. `null` while it is being produced.
    pub manifest_artifact_id: Option<Uuid>,
    /// Pull request numbers: P4.1 reads `#N` from the commit message, empty when there is none.
    pub change_requests: Vec<i32>,
    /// Environments that currently pin this release.
    pub running_in: Vec<DbtReleaseEnvRef>,
    pub source: DbtReleaseSource,
}

/// A release with its changelog (the detail view).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReleaseDetailDto {
    #[serde(flatten)]
    pub release: DbtReleaseDto,
    /// Commit subjects between the previous release and this one, newest first.
    pub changelog: Vec<DbtChangelogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtChangelogEntry {
    pub sha: String,
    pub subject: String,
    pub author: Option<String>,
    pub committed_at: DateTime<Utc>,
    pub change_request: Option<i32>,
}

/// One page of releases, newest first. Pass `next_cursor` as `cursor` for the next page.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReleasePage {
    pub items: Vec<DbtReleaseDto>,
    pub next_cursor: Option<String>,
}

/// Body of `POST .../releases`: Egret checks out `sha`, runs `dbt parse` and stores the manifest.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateReleaseRequest {
    /// Full 40-character commit SHA.
    pub sha: String,
}

// ── Promotion policy (part of an environment) ───────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPromotionMode {
    /// A new release in `source_env` deploys here by itself.
    Auto,
    /// A person requests the deployment; approvals apply.
    Manual,
}

/// A recurring window in which promotions are refused (rollback is still allowed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtFreezeWindow {
    /// Standard 5-field crontab for the start of the window.
    pub cron: String,
    pub duration_minutes: i32,
    /// IANA zone the crontab is evaluated in.
    pub tz: String,
}

/// Also the body of `PATCH .../environments/{env}/promotion-policy` (needs `dbt:policy:manage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPromotionPolicy {
    pub mode: DbtPromotionMode,
    /// The environment whose release this one follows; `null` for the first environment.
    pub source_env: Option<Uuid>,
    /// 0 to 3.
    pub required_approvals: i32,
    /// Always `false` in P4.1: the requester and the author of the release's commits cannot
    /// approve. The field is returned so clients can show it; sending `true` is a 400.
    pub allow_self_approval: bool,
    /// Wait this long after approval before deploying.
    pub wait_minutes: i32,
    pub freeze_windows: Vec<DbtFreezeWindow>,
}

// ── Deployments ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDeploymentStatus {
    PendingApproval,
    Approved,
    Deploying,
    Active,
    Failed,
    Rejected,
    Cancelled,
    /// A newer deployment became `active` in the same environment.
    Superseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDeploymentKind {
    Promote,
    /// Back to an earlier release; skips approval.
    Rollback,
    /// Runs the environment's current release again through write-audit-publish, building into
    /// a fresh schema.
    Redeploy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtApprovalDecision {
    Approve,
    Reject,
}

/// A person, as the deployment screens name them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtUserRef {
    pub id: Uuid,
    /// The user's name, or their email when they have none.
    pub display_name: String,
}

/// What the caller may do with a deployment right now, by the rules the server enforces:
/// permission, self-approval, authorship of the release's commits and the deployment's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentViewerCan {
    pub approve: bool,
    pub reject: bool,
    /// While `pending_approval` or `approved` (not yet `deploying`): the requester, or whoever
    /// holds `dbt:policy:manage`.
    pub cancel: bool,
}

/// A step that ended a deployment early: who did it, why (when a reason was given) and when.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentEvent {
    /// `null` when the user no longer exists.
    pub actor: Option<DbtUserRef>,
    pub reason: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentApprovalDto {
    pub user: Uuid,
    pub display_name: String,
    pub decision: DbtApprovalDecision,
    pub reason: Option<String>,
    pub at: DateTime<Utc>,
}

/// The steps of a deployment, in the order they happen; later ones are `null` until they do.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentTimeline {
    pub requested_at: DateTime<Utc>,
    pub requested_by: Option<Uuid>,
    pub approvals: Vec<DbtDeploymentApprovalDto>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Why the deployment ended in `failed`, one line.
    pub error: Option<String>,
    /// When a newer deployment took over (status `superseded`).
    pub superseded_at: Option<DateTime<Utc>>,
    /// Who cancelled it, and why: a rollback that took its place says
    /// `Cancelled by rollback to r<N>`. Set when the status is `cancelled`.
    pub cancelled: Option<DbtDeploymentEvent>,
    /// Who rejected it and the reason they gave. Set when the status is `rejected`.
    pub rejected: Option<DbtDeploymentEvent>,
    /// The write-audit-publish steps of an environment with `wap.enabled`, in order (empty
    /// otherwise): `grants_requested`, `grants_effective`, `write_started`, `audit_passed` or
    /// `audit_failed`, `publish_started`, `publish_finished`, `gc_done` or `gc_failed`.
    #[serde(default)]
    pub phases: Vec<DbtDeploymentPhaseEvent>,
}

/// One step of a write-audit-publish deployment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentPhaseEvent {
    pub kind: String,
    pub at: DateTime<Utc>,
    /// One line, e.g. the audit's failing tests or the engine's error.
    pub detail: Option<String>,
}

/// The phase of a write-audit-publish deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDeploymentPhase {
    Granting,
    Writing,
    Auditing,
    Publishing,
    Gc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtWapGcState {
    Pending,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtWapAuditTest {
    pub name: String,
    /// `pass`, `fail`, `error` or `skipped`.
    pub status: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtWapAudit {
    pub passed: i32,
    pub failed: i32,
    pub skipped: i32,
    pub tests: Vec<DbtWapAuditTest>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtWapPublish {
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub views: i32,
}

/// What a write-audit-publish deployment did, as far as it got.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentWap {
    /// `__r<release number>`.
    pub schema_suffix: String,
    pub schemas: Vec<String>,
    pub grants_ready_at: Option<DateTime<Utc>>,
    pub models_rebuilt: i32,
    pub models_reused: i32,
    pub audit: Option<DbtWapAudit>,
    pub publish: Option<DbtWapPublish>,
    pub gc: Option<DbtWapGcState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentDto {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub release_id: Uuid,
    /// The release the environment ran before; `null` for its first deployment.
    pub from_release_id: Option<Uuid>,
    pub kind: DbtDeploymentKind,
    pub status: DbtDeploymentStatus,
    pub note: Option<String>,
    pub required_approvals: i32,
    /// `null` for an automatic promotion, or when the requester no longer exists.
    pub requested_by: Option<DbtUserRef>,
    /// When an `approved` deployment goes live by itself (the last approval plus the policy's
    /// `wait_minutes`); `null` in every other status. Cancel it to stop it.
    pub activates_at: Option<DateTime<Utc>>,
    pub viewer_can: DbtDeploymentViewerCan,
    pub updated_at: DateTime<Utc>,
    /// Set while `status` is `deploying` in an environment with `wap.enabled`; `null` otherwise.
    /// The statuses themselves are unchanged.
    pub phase: Option<DbtDeploymentPhase>,
    /// The phase a `failed` deployment stopped in.
    pub failed_phase: Option<DbtDeploymentPhase>,
    /// The run that built the release schema (its log).
    pub run_id: Option<Uuid>,
    /// `null` for an environment without write-audit-publish.
    pub wap: Option<DbtDeploymentWap>,
}

/// A deployment with its timeline (the detail view).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentDetailDto {
    #[serde(flatten)]
    pub deployment: DbtDeploymentDto,
    pub timeline: DbtDeploymentTimeline,
    /// The steps of an Airflow deployment, in the order they started; empty without Airflow.
    #[serde(default)]
    pub steps: Vec<DbtRolloutStep>,
    /// Airflow must have loaded the release by then.
    #[serde(default)]
    pub confirm_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub confirm_seconds: Option<i64>,
    /// The try this deployment waits for.
    #[serde(default)]
    pub waits_for_try: Option<DbtTryRef>,
    #[serde(default)]
    pub failure: Option<DbtRolloutFailure>,
}

/// One page of deployments, newest first. Pass `next_cursor` as `cursor` for the next page.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentPage {
    pub items: Vec<DbtDeploymentDto>,
    pub next_cursor: Option<String>,
}

/// Body of `POST .../environments/{env}/deployments`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateDeploymentRequest {
    pub release_id: Uuid,
    pub kind: DbtDeploymentKind,
    pub note: Option<String>,
    /// Must be `true` for the first deployment of a WAP environment whose tables were not
    /// adopted yet: the tables in the published schema are renamed into the release schema and
    /// the published names become views. Without it that deployment is refused with 409
    /// `wap_adoption_required`.
    #[serde(default)]
    pub confirm_adopt: Option<bool>,
    /// The daily partitions this deployment backfills. The server counts them itself (`to` minus
    /// `from`, both included); the count is never taken from the client. More than one partition
    /// in a production environment always needs an approval, whatever the promotion policy says.
    /// `to` before `from` is 400 `validation`.
    #[serde(default)]
    pub backfill: Option<DbtBackfillRange>,
    /// Only says "this is a backfill". Its number is NOT trusted: without `backfill` the server
    /// cannot count the partitions and treats the deployment as a backfill over many, so a
    /// production deployment waits for an approval. Send `backfill` instead.
    #[serde(default)]
    pub backfill_partitions: Option<u32>,
}

/// Body of `POST .../environments/{env}/redeploy`: run the environment's current release again
/// through write-audit-publish.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRedeployRequest {
    pub note: Option<String>,
    /// Must be `true` when the environment has not adopted its tables yet (as for a deployment).
    #[serde(default)]
    pub confirm_adopt: Option<bool>,
}

/// A range of daily partitions, both ends included.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillRange {
    pub from: chrono::NaiveDate,
    pub to: chrono::NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRejectDeploymentRequest {
    /// Required: 1 to 1000 characters (400 `validation` otherwise).
    #[serde(default)]
    #[schema(required = true)]
    pub reason: String,
}

// ── Home inbox ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtInboxKind {
    /// A deployment waiting for the caller's approval.
    DeploymentApproval,
    /// A failed run of a job the caller owns.
    FailedRun,
    /// A pull request. `status` is one of `changes_requested`, `approved`,
    /// `merge_blocked_by_host`, `needs_review`, `override_used` or `policy_invalid`; `href` opens
    /// the pull request (or the project, for `policy_invalid`).
    ChangeRequest,
    /// A pipeline whose latest run failed, for a caller with `pipeline:manage` (P4.4).
    PipelineFailed,
    /// A backfill that ended `failed` or `partially_failed` (P4.4).
    BackfillFailed,
    /// A backfill waiting for the caller's approval (P4.4).
    BackfillApproval,
    /// A source or model the caller has a freshness alert on is past its limit (P4.5).
    FreshnessLate,
    /// The caller was mentioned in, or assigned to, an issue or a pull request and has not
    /// opened it since (A10 T6). `status` is `mentioned` or `assigned`.
    PlanNotice,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtInboxItem {
    pub kind: DbtInboxKind,
    pub title: String,
    pub status: String,
    /// Who the item waits on, when it waits on somebody.
    pub waiting_on: Option<String>,
    pub updated_at: DateTime<Utc>,
    /// Frontend route that opens the item.
    pub href: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtInboxPage {
    pub items: Vec<DbtInboxItem>,
}

/// Whether the issues of a deployment could be worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDeploymentIssuesState {
    Ready,
    /// What one of the two releases contains is still being read; ask again.
    Pending,
    /// It could not be read and will not be.
    Unavailable,
}

/// The issues whose change a deployment brings or takes back, compared with the release the
/// environment ran before. For a deployment that waits or failed: what it would do. Both lists
/// are empty unless `state` is `ready`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDeploymentIssues {
    pub state: DbtDeploymentIssuesState,
    /// The deployment runs the release the environment already had (a re-run, or taking one back).
    pub same_release: bool,
    /// Ordered by number, at most 100.
    pub brings: Vec<DbtPlanningIssueRef>,
    /// Ordered by number, at most 100. An issue also in `brings` is not repeated here.
    pub takes_back: Vec<DbtPlanningIssueRef>,
    /// A list was cut at 100.
    pub truncated: bool,
}
