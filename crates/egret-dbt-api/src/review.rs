//! dbt Studio P4.3 (PR-A and PR-B, contract stage): reviews, the merge gate, merge, the diff
//! views, the project policy and the host-login identity map.
//!
//! The routes are implemented; the shapes below are the contract the frontend client is built from. The gate is one answer to
//! "why can I not merge yet and what do I do": the server evaluates it with a pure function and
//! the UI renders `requirements` as they come. See `drafts/p4.3-api-contract.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::changes::{DbtCiBaseline, DbtGitHostKind, DbtPlanChange};
use crate::release::DbtUserRef;

// ── Reviews ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtReviewVerdict {
    Approve,
    RequestChanges,
    /// A general comment; never counts toward the gate.
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtReviewState {
    Active,
    /// A commit was pushed after the review; it stays in the history and no longer counts.
    Stale,
    Dismissed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtReviewSource {
    Egret,
    Github,
}

/// Why an otherwise valid review does not count toward the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtReviewNotCounted {
    Stale,
    /// The reviewer is the author of the pull request.
    Author,
    /// The reviewer's egret user lacks `dbt:review`.
    MissingPermission,
    /// A host login no admin has mapped to an egret user yet.
    UnmappedLogin,
    Dismissed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReviewer {
    /// The egret user, when known (an egret review, or a host login that is mapped).
    pub user: Option<DbtUserRef>,
    /// The host login, for a review that came from the host.
    pub host_login: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrReview {
    pub id: Uuid,
    pub verdict: DbtReviewVerdict,
    pub state: DbtReviewState,
    pub reviewer: DbtReviewer,
    pub source: DbtReviewSource,
    /// The commit the reviewer looked at.
    pub head_sha: String,
    pub body: Option<String>,
    pub submitted_at: DateTime<Utc>,
    pub dismissed_by: Option<DbtUserRef>,
    pub dismiss_reason: Option<String>,
    pub counts_toward_gate: bool,
    pub not_counted_reason: Option<DbtReviewNotCounted>,
}

/// Newest first; stale and dismissed reviews are included so the UI can say why they do not count.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrReviewList {
    pub items: Vec<DbtCrReview>,
}

/// Body of `POST .../change-requests/{n}/reviews`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSubmitReviewRequest {
    pub verdict: DbtReviewVerdict,
    /// Required for `request_changes`.
    pub body: Option<String>,
    /// The commit the reviewer is looking at. It must be the pull request's current head,
    /// otherwise the answer is 409 `review_head_changed`.
    pub head_sha: String,
}

/// Body of `POST .../reviews/{review}/dismiss`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDismissReviewRequest {
    pub reason: String,
}

// ── Classification ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtChangeClass {
    Minor,
    /// A public model added or removed, a source added, a grain or a contract changed.
    ModelExtending,
    /// The plan is not ready; the gate treats it as `model_extending`.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrClassification {
    pub class: DbtChangeClass,
    /// `public_model_added:<name>`, `source_added:<s>`, `grain_changed:<m>`,
    /// `contract_changed:<m>`.
    pub reasons: Vec<String>,
    pub computed_for_head: String,
    /// Set when a person raised the class; a class is never lowered.
    pub overridden_to: Option<DbtChangeClass>,
}

/// Body of `POST .../change-requests/{n}/classification`. Only `model_extending` is accepted;
/// lowering is 422 `classification_downgrade`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRaiseClassificationRequest {
    pub class: DbtChangeClass,
    pub reason: String,
}

// ── Merge gate ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRequirementStatus {
    Met,
    Unmet,
    /// Waiting on something that is running (CI), not a failure.
    Pending,
    /// Cannot be met until something else changes (an invalid policy).
    Blocked,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtGateActionKind {
    RerunCi,
    OpenCheck,
    RequestReview,
    Approve,
    Undraft,
    OpenConflicts,
    OpenDesignRecord,
    /// No design is linked to the pull request (`require: approved`).
    LinkDesign,
    /// The linked design is not approved; `target` is its name.
    OpenDesign,
    OpenPolicy,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateAction {
    pub kind: DbtGateActionKind,
    pub label: String,
    /// What the action opens (a check name, a path); null when the kind needs none.
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateFix {
    pub text: String,
    pub action: DbtGateAction,
}

/// Who can do what the requirement waits for: an egret user, a role or a group.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateWaitingOn {
    /// The user, with the display name (the name, else the email) so a screen can show it.
    pub user: Option<DbtUserRef>,
    /// The host login an admin confirmed for `user`; null when none was confirmed.
    #[serde(default)]
    pub login: Option<String>,
    pub role: Option<String>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateCheckEvidence {
    pub name: String,
    pub status: String,
    pub run_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateEvidence {
    pub have: Option<i32>,
    pub need: Option<i32>,
    pub from: Vec<DbtUserRef>,
    pub check: Option<DbtGateCheckEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateRequirement {
    /// `open`, `not_draft`, `mergeable`, `fresh_head`, `checks:<name>`, `approvals`,
    /// `no_changes_requested`, `owners:<group>`, `author_not_reviewer`, `design_record`,
    /// `host_protection`, `policy_valid` or `custom:<name>`.
    pub id: String,
    pub title: String,
    pub status: DbtRequirementStatus,
    pub summary: String,
    pub fix: Option<DbtGateFix>,
    pub waiting_on: Vec<DbtGateWaitingOn>,
    pub evidence: DbtGateEvidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtMergeMethod {
    Squash,
    Merge,
    Rebase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPolicySource {
    /// `egret.yml` read from the base commit.
    EgretYml,
    /// The built-in defaults: the project has no valid `egret.yml` yet.
    Default,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGatePolicy {
    pub source: DbtPolicySource,
    pub source_sha: Option<String>,
    /// The workspace floor raised a value the project asked to lower.
    pub floor_applied: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateMethods {
    pub allowed: Vec<DbtMergeMethod>,
    pub default: DbtMergeMethod,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateViewer {
    pub can_review: bool,
    pub can_merge: bool,
    pub can_override: bool,
    /// Why the Merge button is off for this caller, when it is.
    pub why_not_merge: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGateNextStep {
    pub requirement_id: String,
    pub text: String,
}

/// The merge gate of one pull request at its current head. Computed from the database only; it
/// writes nothing and does not call the host.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMergeGate {
    pub head_sha: String,
    pub evaluated_at: DateTime<Utc>,
    pub can_merge: bool,
    pub classification: DbtCrClassification,
    pub policy: DbtGatePolicy,
    pub next_step: Option<DbtGateNextStep>,
    /// Fixed order; `unmet` and `blocked` first.
    pub requirements: Vec<DbtGateRequirement>,
    pub methods: DbtGateMethods,
    pub viewer: DbtGateViewer,
}

// ── Merge ───────────────────────────────────────────────────────────────────

/// Override of an unmet gate. Accepted only when the workspace floor allows it and the caller
/// holds `dbt:gate:override`; never for the author's own pull request.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMergeOverride {
    /// At least 10 characters.
    pub reason: String,
}

/// Body of `POST .../change-requests/{n}/merge`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMergeRequest {
    /// Default: the gate's default method (`squash`).
    pub method: Option<DbtMergeMethod>,
    /// The head the caller saw; a different current head is 409 `merge_head_changed`.
    pub head_sha: String,
    /// Default `"<title> (#<n>)"`, so a release can still read the pull request number.
    pub commit_title: Option<String>,
    pub commit_message: Option<String>,
    pub r#override: Option<DbtMergeOverride>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMergeResult {
    pub merged_sha: String,
    pub method: DbtMergeMethod,
    /// The merge went through an override.
    pub overridden: bool,
}

// ── Files, diff, manifest diff ──────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtFileChangeStatus {
    Added,
    Modified,
    Removed,
    Renamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCrFileKind {
    Model,
    Source,
    Test,
    Macro,
    Yaml,
    Seed,
    Snapshot,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrFile {
    pub path: String,
    pub status: DbtFileChangeStatus,
    pub previous_path: Option<String>,
    pub additions: i32,
    pub deletions: i32,
    pub kind: DbtCrFileKind,
    /// The dbt `unique_id` of the model the file defines, when it is one.
    pub model: Option<String>,
    /// Owner groups of `owners` rules this file touches.
    pub owners_hit: Vec<String>,
    pub too_large: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrFiles {
    pub head_sha: String,
    pub files: Vec<DbtCrFile>,
    /// The host lists at most 3000 files.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrDiff {
    pub path: String,
    pub language: String,
    /// Unified patch; null when the file is binary or too large.
    pub patch: Option<String>,
    pub truncated: bool,
    pub too_large: bool,
    /// The host's page for the file, when the patch is not served.
    pub host_url: Option<String>,
    pub base_sha: Option<String>,
    pub head_sha: String,
}

/// A value before and after.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtValueChange {
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtManifestModelDiff {
    pub unique_id: String,
    pub name: String,
    pub change: DbtPlanChange,
    pub columns_added: Vec<String>,
    pub columns_removed: Vec<String>,
    pub columns_changed: Vec<String>,
    pub materialization: Option<DbtValueChange>,
    pub grain: Option<DbtValueChange>,
    pub unique_key: Option<DbtValueChange>,
    pub access: Option<DbtValueChange>,
    pub contract_changed: bool,
    pub checksum_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtManifestDiff {
    pub head_sha: String,
    pub baseline: Option<DbtCiBaseline>,
    pub models: Vec<DbtManifestModelDiff>,
    pub sources_added: Vec<String>,
    pub sources_removed: Vec<String>,
}

// ── Policy ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtModelExtendingPolicy {
    pub required_approvals: i32,
    /// `project_owner` requires an approval of a project owner.
    pub require: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtReviewPolicy {
    pub required_approvals: i32,
    pub dismiss_stale: bool,
    pub allow_self_approval: bool,
    pub model_extending: DbtModelExtendingPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMergePolicy {
    pub methods: Vec<DbtMergeMethod>,
    pub require_mergeable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtChecksPolicy {
    /// Check names that must pass: `parse`, `lint`, `impact`, `slim-build`, `tests`, `data-diff`, or the
    /// name of a custom check declared in `custom`.
    pub required: Vec<String>,
    /// Custom checks from `checks.custom` in `egret.yml`; each runs in the CI pod and reports as
    /// the check `<name>` and the commit status `egret/ci/<name>`.
    #[serde(default)]
    pub custom: Vec<DbtCustomCheck>,
    /// `checks.data_diff` in `egret.yml` (P4.5). Off by default; never blocks merge unless
    /// `data-diff` is in `required`.
    #[serde(default)]
    pub data_diff: DbtDataDiffPolicy,
}

/// `checks.data_diff` of `egret.yml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffPolicy {
    /// Default `false`.
    pub enabled: bool,
    /// Models compared per run; the rest are skipped as `too_large`. Default 20.
    pub max_models: i32,
    /// Rows per table, counted first; above it a model with no `filter` is skipped. Default
    /// 50 000 000.
    pub max_rows: i64,
    /// Seconds for the whole check. Default 600.
    pub timeout_s: i32,
}

impl Default for DbtDataDiffPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_models: 20,
            max_rows: 50_000_000,
            timeout_s: 600,
        }
    }
}

/// One custom check: a command run in the CI job after the built-in checks.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCustomCheck {
    /// `^[a-z0-9][a-z0-9_-]{0,39}$`, never a built-in check name.
    pub name: String,
    /// The shell command, run in the checkout of the pull request's head.
    pub run: String,
    /// Seconds, 1 to 900.
    pub timeout_s: i32,
    /// `true` hands the check a short-lived engine token (`DBT_ENV_SECRET_EGRET_ENGINE_TOKEN`),
    /// valid for the check's own time limit at most. Default `false`: the script gets none.
    #[serde(default)]
    pub needs_engine: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtOwnerRule {
    pub paths: Vec<String>,
    /// `user:<uuid>`, `role:<name>` or `group:<name>`.
    pub owners: Vec<String>,
    pub approvals: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignGatePolicy {
    pub enabled: bool,
    pub path: String,
    pub status: String,
    /// `changed` (a design file under `path` changes with status `status`) or `approved` (the
    /// pull request links a design that is approved). `exists` is not supported yet.
    pub require: String,
}

/// The review and merge part of `egret.yml`, as the server understands it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtProjectPolicyDoc {
    pub version: i32,
    pub review: DbtReviewPolicy,
    pub merge: DbtMergePolicy,
    pub checks: DbtChecksPolicy,
    pub owners: Vec<DbtOwnerRule>,
    pub project_owners: Vec<String>,
    pub protected_paths: Vec<String>,
    pub design_gate: DbtDesignGatePolicy,
    /// Macros a `dbt.run_operation` step may run (`run_operations:` in `egret.yml`). Empty when
    /// the file has none: every such step is refused.
    #[serde(default)]
    pub run_operations: Vec<String>,
}

/// The workspace floor: a project may be stricter, never looser.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPolicyFloor {
    pub min_approvals: i32,
    pub forbid_self_approval: bool,
    pub required_checks: Vec<String>,
    /// Whether `platform_admin` may override a merge gate. Off by default.
    pub allow_override: bool,
    pub require_design_gate: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPolicyError {
    pub line: Option<i32>,
    pub column: Option<i32>,
    pub message: String,
}

/// Body of `GET .../policy`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPolicyDto {
    pub source: DbtPolicySource,
    pub source_sha: Option<String>,
    pub loaded_at: Option<DateTime<Utc>>,
    pub effective: DbtProjectPolicyDoc,
    pub floor: DbtPolicyFloor,
    /// Why the last `egret.yml` was not taken; the gate keeps the last valid one meanwhile.
    pub errors: Vec<DbtPolicyError>,
    /// Keys whose project value the workspace floor raised.
    pub overridden_by_floor: Vec<String>,
}

// ── Host identities ─────────────────────────────────────────────────────────

/// An admin-confirmed link between a host login and an egret user. Reviews from an unmapped login
/// do not count toward the gate.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHostIdentity {
    pub host_kind: DbtGitHostKind,
    pub login: String,
    pub user: DbtUserRef,
    pub confirmed_by: Option<DbtUserRef>,
    pub confirmed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHostIdentityList {
    pub items: Vec<DbtHostIdentity>,
}

/// Body of `PUT .../host-identities`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPutHostIdentityRequest {
    pub host_kind: DbtGitHostKind,
    pub login: String,
    pub user_id: Uuid,
}

/// Error body of `POST .../merge`: the usual `error` and `code`, plus the gate that was evaluated
/// when the code is `gate_not_satisfied`, so the UI shows the reasons without another request.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMergeErrorBody {
    pub error: String,
    pub code: Option<String>,
    pub gate: Option<DbtMergeGate>,
}

// ── Asking for reviews ──────────────────────────────────────────────────────

/// What a reviewer said about the current head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCrReviewerState {
    Waiting,
    Approved,
    ChangesRequested,
    Commented,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrReviewer {
    /// `null` for a host login nobody mapped to a user.
    #[schema(required = true)]
    pub person: Option<crate::DbtPlanningPerson>,
    #[schema(required = true)]
    pub login: Option<String>,
    pub state: DbtCrReviewerState,
    /// Someone asked this person: the set `PUT .../reviewers` replaces.
    pub asked: bool,
    /// The policy rule that requires this person; such a reviewer cannot be removed.
    #[schema(required = true)]
    pub by_rule: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrReviewers {
    pub items: Vec<DbtCrReviewer>,
    /// The caller may change who is asked.
    pub can_edit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCrReviewerCandidates {
    pub people: Vec<crate::DbtPlanningPerson>,
}

/// Body of `PUT .../reviewers`: the whole set of asked people.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSetCrReviewersRequest {
    pub user_ids: Vec<Uuid>,
}
