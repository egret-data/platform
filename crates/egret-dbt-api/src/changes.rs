//! dbt Studio P4.2 (PR-A): the git host connection, change requests, CI runs, the Plan and the
//! data preview.
//!
//! The routes are implemented; the shapes below are the contract the frontend client is built from. A change request is the
//! egret view of one pull request on the project's git host; its `number` is the host's PR number.
//! See `drafts/p4.2-api-contract.md` (sections 1 to 3).

use crate::planning::{
    DbtPlanningDelivery, DbtPlanningIssueRef, DbtPlanningProjectRef, DbtPlanningPullState,
};
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::release::DbtUserRef;

// ── Git host connection ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtGitHostKind {
    /// GitHub, or GitHub Enterprise through `api_base_url`. GitLab and Gitea come later.
    Github,
}

/// Whether egret can post commit statuses to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtStatusPublish {
    Ok,
    Failing,
    Unknown,
}

/// The webhook the host calls. The secret is never shown here.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitHostWebhook {
    /// A webhook secret exists for the project.
    pub configured: bool,
    /// The URL to paste into the host's webhook settings.
    pub url: String,
    pub last_delivery_at: Option<DateTime<Utc>>,
    /// Outcome of the last delivery: `accepted`, `duplicate`, `ignored` or `rejected`.
    pub last_delivery_status: Option<String>,
}

/// Result of the last check of the token against the host.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitHostTokenCheck {
    pub ok: bool,
    pub scopes: Vec<String>,
    pub checked_at: DateTime<Utc>,
}

/// The project's git host connection (`GET .../git-host`). Neither the token nor the webhook
/// secret is ever returned: only the id of the workspace secret that holds the token.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitHostDto {
    pub kind: DbtGitHostKind,
    /// `null` for github.com.
    pub api_base_url: Option<String>,
    /// `owner/name`, read from the project's repository URL.
    pub repo: String,
    pub token_secret_id: Uuid,
    pub webhook: DbtGitHostWebhook,
    /// Why the connection writes nothing, for a person to act on; absent while there is no
    /// reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    pub status_publish: DbtStatusPublish,
    pub token_check: Option<DbtGitHostTokenCheck>,
}

/// Body of `PUT .../git-host`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPutGitHostRequest {
    pub kind: DbtGitHostKind,
    /// For GitHub Enterprise; the host must pass the egress policy. Omit for github.com.
    pub api_base_url: Option<String>,
    /// A basic-auth workspace secret whose password is the token (fine-grained PAT: contents,
    /// pull requests and commit statuses read/write).
    pub token_secret_id: Uuid,
}

/// Returned once by `POST .../git-host/webhook-secret`; calling it again rotates the secret
/// (the previous one stays valid for 10 minutes).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtWebhookSecretDto {
    pub webhook_url: String,
    /// Shown this once: paste it into the host's webhook settings.
    pub secret: String,
}

/// Answer of the public webhook route.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtWebhookAck {
    /// `accepted`, `duplicate` or `ignored`.
    pub outcome: String,
}

// ── Change requests ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtChangeRequestStatus {
    Open,
    Merged,
    Closed,
}

/// Rollup of the CI runs of a pull request's head commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCiState {
    /// No CI run yet.
    None,
    Queued,
    Running,
    Passed,
    Failed,
    /// Infrastructure error (pod, git, grant), not a red dbt run.
    Errored,
    Cancelled,
    /// The pull request sat idle past `stale_days`; its CI schema was dropped.
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCiSchemaState {
    None,
    Active,
    Dropped,
    DropFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtSyncState {
    Ok,
    /// The last reconcile with the host failed.
    Stale,
    /// The project's git host connection was removed.
    Disconnected,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrHost {
    pub kind: DbtGitHostKind,
    /// The pull request on the host.
    pub url: String,
    /// `null` while the host has not computed it.
    pub mergeable: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrAuthor {
    /// The egret user, when the host login maps to one.
    pub user: Option<DbtUserRef>,
    pub host_login: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrCi {
    pub state: DbtCiState,
    pub run_id: Option<Uuid>,
    /// The commit the run was for.
    pub head_sha: Option<String>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrSchema {
    /// `ci_<project8>_<n>`; `null` before the first CI run.
    pub name: Option<String>,
    pub state: DbtCiSchemaState,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrSync {
    pub state: DbtSyncState,
    pub last_synced_at: Option<DateTime<Utc>>,
}

/// What the caller may do with a pull request right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtCrViewerCan {
    pub edit: bool,
    pub close: bool,
    pub reopen: bool,
    pub rerun_ci: bool,
    pub preview: bool,
}

/// One pull request: the egret view of a pull request on the host. `description` is left out of list items.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtChangeRequestDto {
    pub id: Uuid,
    /// The pull request number on the host (also the `#N` in squash commits and in
    /// `DbtReleaseDto.change_requests`).
    pub number: i32,
    pub title: String,
    pub description: Option<String>,
    pub status: DbtChangeRequestStatus,
    pub draft: bool,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub host: DbtCrHost,
    pub author: DbtCrAuthor,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub merged_at: Option<DateTime<Utc>>,
    pub merged_sha: Option<String>,
    pub closed_at: Option<DateTime<Utc>>,
    pub closed_by: Option<DbtUserRef>,
    pub ci: DbtCrCi,
    pub schema: DbtCrSchema,
    pub sync: DbtCrSync,
    /// Releases that contain this pull request (after it merged).
    pub release_ids: Vec<Uuid>,
    pub viewer_can: DbtCrViewerCan,
    /// The linked design; `null` when none.
    #[serde(default)]
    pub design: Option<crate::designs::DbtDesignRefDto>,
}

/// One entry of a pull request's timeline. `kind`: `opened`, `edited`, `draft_changed`,
/// `head_updated`, `ci_queued`, `ci_started`, `ci_passed`, `ci_failed`, `ci_errored`,
/// `ci_cancelled`, `ci_superseded`, `status_publish_failed`, `merged`, `closed`, `reopened`,
/// `sync_conflict`, `schema_dropped`, `webhook_ignored_fork`, `design_linked`, `design_unlinked`
/// (`data.design` is the design's name), `comment` (see `comment`), `review_submitted`,
/// `review_synced`, `review_dismissed`, `review_stale` (see `review`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrEvent {
    pub id: Uuid,
    pub kind: String,
    /// `null` for the host, the webhook or the system.
    pub actor: Option<DbtUserRef>,
    /// Kind-specific details (a sha, a check name, a reason); never a secret.
    pub data: serde_json::Value,
    pub at: DateTime<Utc>,
    /// The text of a `comment` entry; `null` for every other kind.
    pub comment: Option<DbtCrComment>,
    /// The review of a `review_submitted` or `review_synced` entry; `null` otherwise.
    pub review: Option<DbtCrTimelineReview>,
    /// People named in the comment; empty for every other kind.
    #[serde(default)]
    pub mentions: Vec<crate::DbtPlanningPerson>,
}

/// A comment on a pull request. It is stored in Egret only, never counts for the merge gate and
/// never changes a review.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrComment {
    /// Markdown; `null` once deleted.
    pub body_md: Option<String>,
    pub edited_at: Option<DateTime<Utc>>,
    pub deleted: bool,
    pub can_edit: bool,
    pub can_delete: bool,
}

/// A review as the timeline shows it. Whether it counts for the merge gate is in the list of
/// reviews.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrTimelineReview {
    pub id: Uuid,
    pub reviewer: crate::DbtReviewer,
    pub verdict: crate::DbtReviewVerdict,
    pub state: crate::DbtReviewState,
    pub head_sha: String,
    pub body: Option<String>,
    pub dismiss_reason: Option<String>,
    pub submitted_at: DateTime<Utc>,
}

/// Body of a new or edited pull request comment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtCrCommentRequest {
    /// Markdown, at most 10,000 characters.
    pub body_md: String,
}

/// One commit of a pull request.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCommit {
    pub sha: String,
    pub message_first_line: String,
    pub author_name: String,
    /// The account on the Git host; `null` when the commit's address belongs to none.
    pub author_login: Option<String>,
    pub committed_at: DateTime<Utc>,
}

/// The commits of a pull request, oldest first, at most 250.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCommitList {
    pub items: Vec<DbtCommit>,
    /// The pull request has more commits than these.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrEventPage {
    pub items: Vec<DbtCrEvent>,
    pub next_cursor: Option<String>,
}

/// A pull request with the newest page of its timeline.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtChangeRequestDetailDto {
    #[serde(flatten)]
    pub change_request: DbtChangeRequestDto,
    pub timeline: DbtCrEventPage,
    /// `null` unless the pull request is merged and its dbt project has an environment; also
    /// for a reader without `dbt:environment:read`.
    #[schema(required = true)]
    pub delivery: Option<DbtPlanningDelivery>,
    /// The pull request that reverted this one; set only when `delivery` is `reverted`.
    #[schema(required = true)]
    pub reverted_by: Option<i32>,
}

/// One page of pull requests, most recently updated first.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtChangeRequestPage {
    pub items: Vec<DbtChangeRequestDto>,
    pub next_cursor: Option<String>,
}

/// Body of `POST .../change-requests`. The branch must already be on the remote (push it from the
/// Studio session first).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateChangeRequestRequest {
    pub branch: String,
    /// Defaults to the project's default branch.
    pub base: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub draft: Option<bool>,
}

/// Body of `PATCH .../change-requests/{n}`; the changes go to the host too.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtUpdateChangeRequestRequest {
    pub title: Option<String>,
    pub description: Option<String>,
    pub draft: Option<bool>,
    /// The title the caller edited from. Sent with a change, a different current title on the
    /// host refuses it with `change_request_text_stale`.
    #[serde(default)]
    pub expected_title: Option<String>,
    /// The same for the description.
    #[serde(default)]
    pub expected_description: Option<String>,
    /// The `name` of the design to link; `null` unlinks; absent leaves it as it is.
    #[serde(default, deserialize_with = "crate::designs::present")]
    #[schema(value_type = Option<String>)]
    pub design: Option<Option<String>>,
}

// ── CI runs ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCiTrigger {
    Webhook,
    Push,
    Manual,
    Rerun,
    Reconcile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCiRunStatus {
    Queued,
    Running,
    Passed,
    /// dbt or a test is red.
    Failed,
    /// Infrastructure error.
    Errored,
    Cancelled,
    /// A newer commit replaced it.
    Superseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCheckStatus {
    Queued,
    Running,
    Passed,
    Failed,
    Skipped,
    Errored,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtCheckCounts {
    pub models: i32,
    pub tests: i32,
    pub pass: i32,
    pub fail: i32,
    pub warn: i32,
    pub skipped: i32,
}

/// One check: a built-in (`parse`, `lint`, `impact`, `slim-build`, `tests`) or a custom check
/// declared in `egret.yml` (`checks.custom`), listed after the built-in ones.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCiCheckDto {
    pub name: String,
    pub status: DbtCheckStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// One line, without paths or tracebacks.
    pub summary: Option<String>,
    /// Path of the check's log under this API; `null` when it has none.
    pub log_url: Option<String>,
    pub counts: Option<DbtCheckCounts>,
    /// The DAG check behind a check of the DAG files.
    #[serde(default)]
    pub dag_check_id: Option<Uuid>,
}

/// The release a CI run deferred to.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCiBaseline {
    pub release_id: Uuid,
    pub release_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtStatusPublishState {
    Ok,
    Failed,
    Pending,
}

/// One CI run for one commit of a pull request.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCiRunDto {
    pub id: Uuid,
    pub change_request: i32,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub trigger: DbtCiTrigger,
    pub status: DbtCiRunStatus,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// `ci_<project8>_<n>`.
    pub schema: String,
    /// `null` when there was no release to defer to.
    pub baseline: Option<DbtCiBaseline>,
    pub checks: Vec<DbtCiCheckDto>,
    /// Whether the commit statuses reached the host.
    pub status_publish: DbtStatusPublishState,
    /// Why the run ended `errored`, one line.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCiRunPage {
    pub items: Vec<DbtCiRunDto>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCiNoBaseline {
    /// `slim-build` is `skipped` when the defer environment has no release yet.
    Skip,
    /// Build everything.
    Full,
}

/// The project's CI settings (`GET`/`PUT .../ci-settings`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCiSettings {
    /// Where CI runs: its engine, catalog and run-as principal. `null` until chosen.
    pub environment_id: Option<Uuid>,
    /// Whose release manifest is the baseline; defaults to the production environment.
    pub defer_environment_id: Option<Uuid>,
    pub no_baseline: DbtCiNoBaseline,
    /// dbt `--vars` for CI runs (for example a limit on the data a CI build reads).
    pub vars: BTreeMap<String, String>,
    /// Concurrent CI runs per project (default 2).
    pub max_concurrent: i32,
    /// Days a pull request may idle before its CI schema is dropped (default 14).
    pub stale_days: i32,
}

// ── Plan and preview ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanChange {
    Added,
    Modified,
    Removed,
}

/// `unknown` when the manifest cannot tell (a model without declared columns).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtBreaking {
    Yes,
    No,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanSummary {
    pub added: i32,
    pub modified: i32,
    pub removed: i32,
    pub rebuild_total: i32,
    pub downstream_total: i32,
    pub breaking: i32,
    pub unknown_breaking: i32,
    pub exposures_affected: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanModel {
    pub unique_id: String,
    pub name: String,
    pub resource_type: String,
    pub change: DbtPlanChange,
    pub materialization: Option<String>,
    pub breaking: DbtBreaking,
    /// For example `column_removed:x`, `type_changed:x`, `contract`, `grain_changed`,
    /// `materialization_changed`, `unique_key_changed`, `public_model_removed`.
    pub reasons: Vec<String>,
    /// Whether `state:modified+` rebuilds it.
    pub rebuild: bool,
    pub downstream_count: i32,
    /// Duration of its last build in the baseline environment, a stand-in for a cost estimate.
    pub prod_last_duration_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanDownstream {
    pub unique_id: String,
    pub name: String,
    /// The changed model it descends from.
    pub via: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanExposure {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub owner: Option<String>,
    pub via: String,
}

/// What a pull request would rebuild, from the manifest diff of its head against the baseline.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanDto {
    pub head_sha: String,
    pub baseline: Option<DbtCiBaseline>,
    pub summary: DbtPlanSummary,
    pub models: Vec<DbtPlanModel>,
    pub downstream: Vec<DbtPlanDownstream>,
    pub exposures: Vec<DbtPlanExposure>,
    pub sources_changed: Vec<String>,
    /// Always `null` in P4.2 (no reliable estimate); see `prod_last_duration_s`.
    pub cost_estimate: Option<serde_json::Value>,
    /// `minor` or `model_extending`, from the manifest diff. `null` until P4.3 computes it.
    pub classification: Option<crate::review::DbtCrClassification>,
    /// The data diff check of the latest CI run on the head; `null` when it is off or has not
    /// run (P4.5).
    #[serde(default)]
    pub data_diff_summary: Option<crate::observability::DbtDataDiffSummary>,
}

/// Body of `POST .../change-requests/{n}/preview`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrPreviewRequest {
    /// Name of a model built by the pull request's latest passed CI run.
    pub model: String,
    /// 1 to 100 (default 20).
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrPreviewColumn {
    pub name: String,
    pub r#type: String,
    /// A column mask applies to the caller: every cell of this column is `null`.
    #[serde(default)]
    pub masked: bool,
}

/// A few rows read from the CI schema.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrPreviewDto {
    pub columns: Vec<DbtCrPreviewColumn>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub truncated: bool,
    pub schema: String,
    pub ci_run_id: Uuid,
}

/// Where the review of a pull request stands, by the rules of the merge gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPullRequestReview {
    Required,
    Approved,
    ChangesRequested,
}

/// One pull request in the list of the workspace.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPullRequest {
    pub project: DbtPlanningProjectRef,
    pub number: i32,
    pub title: String,
    pub state: DbtPlanningPullState,
    pub author: DbtCrAuthor,
    pub created_at: DateTime<Utc>,
    #[schema(required = true)]
    pub merged_at: Option<DateTime<Utc>>,
    #[schema(required = true)]
    pub closed_at: Option<DateTime<Utc>>,
    /// `null` when no review is asked for: merged, closed, draft, or a policy that needs none.
    #[schema(required = true)]
    pub review: Option<DbtPullRequestReview>,
    /// The linked issues; `null` without `dbt:plan:read`.
    #[schema(required = true)]
    pub issues: Option<Vec<DbtPlanningIssueRef>>,
    pub ci: DbtCiState,
}

/// A page of the pull request list. `open` and `closed` count the whole search without `is:`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPullRequestPage {
    pub items: Vec<DbtPullRequest>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    pub open: i32,
    pub closed: i32,
}

/// Branch names of a project's repository.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBranchList {
    /// At most 100, the default branch first.
    pub items: Vec<String>,
    pub truncated: bool,
}
