//! Slice A10 (planning): the shapes of spec section 9.2 for endpoints 1 to 23.
//!
//! Fields that are `null` but always present carry `required = true`, so the generated client
//! types them `T | null` and not `T | undefined`.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Reads "absent" as `None` and an explicit `null` as `Some(None)`.
pub(crate) fn present<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

// ── Enums ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningIssueType {
    Bug,
    Feature,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningStatus {
    Todo,
    InProgress,
    InReview,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningCloseReason {
    Completed,
    NotPlanned,
    Duplicate,
}

/// Derived from `status`: `closed` is `status = "done"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningIssueState {
    Open,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningLabelColor {
    Gray,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningPullState {
    Open,
    Draft,
    Merged,
    Closed,
}

/// Where the change of a merged pull request is running: `production`, `staging`, `merged`
/// (in neither), `reverted`, or `pending` while Egret has not yet read what a release contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningDelivery {
    Production,
    Staging,
    Merged,
    Reverted,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningTimelineKind {
    Comment,
    Event,
}

/// The events of an issue's own timeline (spec 9.2). A comment has `event: null`.
/// `issue_linked` and `issue_unlinked` belong to the pull request's timeline, not this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningTimelineEvent {
    Labeled,
    Unlabeled,
    Assigned,
    Unassigned,
    TypeChanged,
    MilestoneChanged,
    StatusChanged,
    Renamed,
    DescriptionEdited,
    ParentChanged,
    SubIssueAdded,
    SubIssueRemoved,
    Closed,
    Reopened,
    PullRequestLinked,
    PullRequestUnlinked,
    BranchCreated,
    BranchRemoved,
}

/// The `state` query filter of `GET …/plan/milestones`; default `open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanningMilestoneState {
    Open,
    Closed,
    All,
}

// ── People, labels, refs ─────────────────────────────────────────────────────

/// A person shown in planning screens, named as the pull request pages show people today.
/// A name that contains `@` is treated as no name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningPerson {
    pub id: Uuid,
    pub display_name: String,
    /// Only when two people share a display name; never the full email.
    #[schema(required = true)]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningLabel {
    pub id: Uuid,
    /// Trimmed, 1 to 50 characters, no control or bidirectional override characters. A label
    /// name refuses `,` and `"` because they would break the search terms (`label:"a,b"`).
    pub name: String,
    pub color: DbtPlanningLabelColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningLabelList {
    pub items: Vec<DbtPlanningLabel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningPersonList {
    pub people: Vec<DbtPlanningPerson>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningProjectRef {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningSubIssueCounts {
    pub total: i32,
    pub closed: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningMilestoneRef {
    pub id: Uuid,
    /// Trimmed, 1 to 100 characters, no control or bidirectional override characters. A
    /// milestone title refuses `,` and `"` because they would break the search terms.
    pub title: String,
    #[schema(required = true)]
    pub due_date: Option<NaiveDate>,
}

/// A pull request linked to an issue. Hidden (the list is `null`) for a reader without
/// `dbt:cr:read`, so no pull request number, title, branch or dbt project reaches them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningPullRef {
    pub project: DbtPlanningProjectRef,
    pub number: i32,
    pub title: String,
    pub state: DbtPlanningPullState,
    /// `null` unless the pull request is merged and its dbt project has an environment; also
    /// for a reader without `dbt:environment:read`, and inside a timeline entry.
    #[schema(required = true)]
    pub delivery: Option<DbtPlanningDelivery>,
    /// The pull request that reverted this one; set only when `delivery` is `reverted`.
    #[schema(required = true)]
    pub reverted_by: Option<i32>,
    pub from_description: bool,
    pub href: String,
}

/// A branch made for an issue. `branches` is empty for a reader without
/// `dbt:cr:read` (no branch name or dbt project is sent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningBranch {
    pub project: DbtPlanningProjectRef,
    pub name: String,
    pub git_command: String,
    #[schema(required = true)]
    pub studio_href: Option<String>,
}

// ── Issues ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssueRef {
    pub number: i32,
    /// `EG-<number>`. `#<number>` is GitHub's number and is never read or written as this.
    pub key: String,
    pub title: String,
    pub state: DbtPlanningIssueState,
    #[schema(required = true)]
    pub close_reason: Option<DbtPlanningCloseReason>,
    pub status: DbtPlanningStatus,
}

/// The fields an issue shares between a list item and an issue detail. The detail replaces
/// the list item's `parent` number with a `parent` reference that carries the same number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssueBase {
    #[serde(flatten)]
    pub r#ref: DbtPlanningIssueRef,
    #[schema(required = true)]
    pub r#type: Option<DbtPlanningIssueType>,
    pub sub_issues: DbtPlanningSubIssueCounts,
    pub assignees: Vec<DbtPlanningPerson>,
    pub labels: Vec<DbtPlanningLabel>,
    #[schema(required = true)]
    pub milestone: Option<DbtPlanningMilestoneRef>,
    /// `null` once the account is deleted.
    #[schema(required = true)]
    pub author: Option<DbtPlanningPerson>,
    /// `null` once the account is deleted.
    #[schema(required = true)]
    pub closed_by: Option<DbtPlanningPerson>,
    #[schema(required = true)]
    pub closed_at: Option<DateTime<Utc>>,
    /// The linked pull requests. `null` for a reader without `dbt:cr:read`: no pull request
    /// number, title, branch or dbt project is sent; `pull_requests_count` stays.
    #[schema(required = true)]
    pub pull_requests: Option<Vec<DbtPlanningPullRef>>,
    /// Kept when `pull_requests` is `null`.
    pub pull_requests_count: i32,
    pub comments_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssue {
    #[serde(flatten)]
    pub base: DbtPlanningIssueBase,
    /// The parent issue's number; `null` for a top-level issue. Lets the pickers leave out
    /// an issue's descendants.
    #[schema(required = true)]
    pub parent: Option<i32>,
}

/// The parent of an issue: its reference and its own sub-issue counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningParentRef {
    #[serde(flatten)]
    pub r#ref: DbtPlanningIssueRef,
    pub sub_issues: DbtPlanningSubIssueCounts,
}

/// What the caller may do with an issue right now; `false` means the control is not shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningViewer {
    pub can_edit: bool,
    pub can_delete: bool,
    pub can_link: bool,
    /// The caller may create a branch now: the rights and at least one dbt project with a
    /// GitHub connection.
    pub can_create_branch: bool,
    /// The dbt projects a branch can be created in, by name; `null` for a caller without the
    /// rights to create one, empty when no project has a GitHub connection.
    #[schema(required = true)]
    pub branch_projects: Option<Vec<DbtPlanningProjectRef>>,
    /// The name a new branch gets when none is given; `null` as `branch_projects`.
    #[schema(required = true)]
    pub branch_name: Option<String>,
}

/// `POST …/plan/issues/{n}/branches`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningCreateBranch {
    /// May be left out when exactly one dbt project has a GitHub connection.
    #[serde(default)]
    pub project_id: Option<Uuid>,
    /// Left out: `<number>-<title>` in lower-case ASCII, at most 60 characters.
    #[serde(default)]
    pub name: Option<String>,
}

/// `DELETE …/plan/issues/{n}/branches`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningRemoveBranch {
    pub project_id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssueDetail {
    #[serde(flatten)]
    pub base: DbtPlanningIssueBase,
    pub description: String,
    /// The `title` and `description` version; a save with an older one is `plan_issue_stale`.
    pub text_version: i32,
    #[schema(required = true)]
    pub parent: Option<DbtPlanningParentRef>,
    /// By number, at most 100.
    pub children: Vec<DbtPlanningIssue>,
    /// The branches no pull request has been opened from yet; empty for a reader without
    /// `dbt:cr:read`.
    pub branches: Vec<DbtPlanningBranch>,
    /// People named in the description, in order. Somebody who is not a member of the workspace
    /// any more reads "Former member".
    pub mentions: Vec<DbtPlanningPerson>,
    pub viewer: DbtPlanningViewer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssuePage {
    pub items: Vec<DbtPlanningIssue>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    pub open: i32,
    pub closed: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningBoardColumn {
    pub status: DbtPlanningStatus,
    pub total: i32,
    /// The 50 cards by last change.
    pub items: Vec<DbtPlanningIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningBoard {
    pub name: String,
    /// Four columns, in status order.
    pub columns: Vec<DbtPlanningBoardColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningBoardName {
    pub name: String,
}

// ── Milestones ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningMilestone {
    #[serde(flatten)]
    pub r#ref: DbtPlanningMilestoneRef,
    pub description: String,
    pub closed: bool,
    pub open_issues: i32,
    pub closed_issues: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningMilestoneList {
    pub items: Vec<DbtPlanningMilestone>,
    pub open: i32,
    pub closed: i32,
}

// ── Timeline ─────────────────────────────────────────────────────────────────

/// The branch of `branch_created`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningEventBranch {
    pub project: DbtPlanningProjectRef,
    pub name: String,
}

/// The data of an issue timeline event. Every field is written on every event and is `null`
/// when the event does not name it. A deleted label or milestone is `null`, so the screen can
/// say "a deleted label"; `from` and `to` are the values the event changed (a title, a status,
/// a version number, a key such as `EG-1`). Pull request fields live on the entry's
/// `pull_request`, not here, except `by_pull_request`: it is always written and is true only
/// on a `closed` event that a merge caused. Without `dbt:cr:read` `pull_request` is `null`,
/// and `by_pull_request` still tells a close by a merge from one by hand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningEventData {
    #[schema(required = true)]
    pub from: Option<String>,
    #[schema(required = true)]
    pub to: Option<String>,
    #[schema(required = true)]
    pub label: Option<DbtPlanningLabel>,
    #[schema(required = true)]
    pub person: Option<DbtPlanningPerson>,
    #[schema(required = true)]
    pub milestone_from: Option<DbtPlanningMilestoneRef>,
    #[schema(required = true)]
    pub milestone_to: Option<DbtPlanningMilestoneRef>,
    #[schema(required = true)]
    pub issue: Option<DbtPlanningIssueRef>,
    #[schema(required = true)]
    pub reason: Option<DbtPlanningCloseReason>,
    #[schema(required = true)]
    pub branch: Option<DbtPlanningEventBranch>,
    /// `true` only on a `closed` event that a merge caused; always written, also for a reader
    /// without `dbt:cr:read` (whose `pull_request` is `null`).
    pub by_pull_request: bool,
}

/// One entry of an issue's timeline: a comment or an event. For a reader without `dbt:cr:read`
/// the `pull_request_linked`, `pull_request_unlinked` and `branch_created` events are left
/// out, and `closed` carries `reason` only (no pull request number or dbt project).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningTimelineEntry {
    pub id: Uuid,
    pub kind: DbtPlanningTimelineKind,
    /// `null` once the account is deleted; a deleted user shows as "Deleted user".
    #[schema(required = true)]
    pub actor: Option<DbtPlanningPerson>,
    /// The event name; `null` for a comment.
    #[schema(required = true)]
    pub event: Option<DbtPlanningTimelineEvent>,
    /// `null` for a comment; an event always writes every field of [`DbtPlanningEventData`].
    #[schema(required = true)]
    pub data: Option<DbtPlanningEventData>,
    /// The pull request an event names (`pull_request_linked`, `pull_request_unlinked` and
    /// `closed` by a merge); `null` for other events and for a reader without `dbt:cr:read`.
    #[schema(required = true)]
    pub pull_request: Option<DbtPlanningPullRef>,
    #[schema(required = true)]
    pub body_md: Option<String>,
    /// People named in the comment, in order, as in the description of an issue.
    pub mentions: Vec<DbtPlanningPerson>,
    pub created_at: DateTime<Utc>,
    #[schema(required = true)]
    pub edited_at: Option<DateTime<Utc>>,
    /// A deleted comment keeps its place without text.
    pub deleted: bool,
    pub can_edit: bool,
    pub can_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningTimelinePage {
    pub items: Vec<DbtPlanningTimelineEntry>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

// ── Issue links (pull request side) ──────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssueLink {
    pub issue: DbtPlanningIssueRef,
    pub from_description: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanningIssueLinkList {
    pub items: Vec<DbtPlanningIssueLink>,
    pub can_edit: bool,
}

// ── Requests ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningCreateIssue {
    pub title: String,
    pub description: Option<String>,
    pub r#type: Option<DbtPlanningIssueType>,
    /// Default `todo`. `done` creates a closed issue, as "Add item" in the Done column does.
    pub status: Option<DbtPlanningStatus>,
    /// The number of the parent issue.
    pub parent: Option<i32>,
    pub milestone: Option<Uuid>,
    pub assignees: Option<Vec<Uuid>>,
    pub labels: Option<Vec<Uuid>>,
}

/// Fields that are absent stay unchanged; an explicit `null` on `type`, `parent` and
/// `milestone` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningUpdateIssue {
    /// `text_version` is required with `title` or `description`.
    pub title: Option<String>,
    pub description: Option<String>,
    pub text_version: Option<i32>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<DbtPlanningIssueType>)]
    pub r#type: Option<Option<DbtPlanningIssueType>>,
    pub status: Option<DbtPlanningStatus>,
    /// Needs `status` "done", sent or already set.
    pub close_reason: Option<DbtPlanningCloseReason>,
    /// The number of the new parent; `null` removes the parent.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i32>)]
    pub parent: Option<Option<i32>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    pub milestone: Option<Option<Uuid>>,
    /// Replaces the whole set, at most 10.
    pub assignees: Option<Vec<Uuid>>,
    /// Replaces the whole set, at most 20.
    pub labels: Option<Vec<Uuid>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningCreateComment {
    pub body_md: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningUpdateComment {
    pub body_md: String,
}

/// `null` resets the board's name to the workspace's name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningUpdateBoard {
    #[schema(required = true)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningCreateLabel {
    /// 1 to 50 characters after trimming; no control or bidirectional override characters;
    /// `,` and `"` are refused (they would break the search terms).
    pub name: String,
    pub color: Option<DbtPlanningLabelColor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningUpdateLabel {
    /// 1 to 50 characters after trimming; no control or bidirectional override characters;
    /// `,` and `"` are refused (they would break the search terms).
    pub name: Option<String>,
    pub color: Option<DbtPlanningLabelColor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningCreateMilestone {
    /// 1 to 100 characters after trimming; no control or bidirectional override characters;
    /// `,` and `"` are refused (they would break the search terms).
    pub title: String,
    pub description: Option<String>,
    pub due_date: Option<NaiveDate>,
}

/// Fields that are absent stay unchanged; an explicit `null` on `due_date` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPlanningUpdateMilestone {
    /// 1 to 100 characters after trimming; no control or bidirectional override characters;
    /// `,` and `"` are refused (they would break the search terms).
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<NaiveDate>)]
    pub due_date: Option<Option<NaiveDate>>,
    pub closed: Option<bool>,
}
