//! dbt Studio PR 22 (G17): designs. A design is a numbered, reviewed document (the plan of a
//! pipeline) stored in the database; `docs/designs/<name>.md` is only its export path.
//!
//! Fields that are `null` but always present carry `required = true`, so the generated client
//! types them `T | null` and not `T | undefined`.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::changes::DbtChangeRequestStatus;
use crate::release::DbtUserRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDesignState {
    Draft,
    InReview,
    Approved,
    /// Shown as "Changes requested".
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDesignTemplate {
    /// The six-section pipeline design.
    Pipeline,
    /// An empty body.
    Blank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDesignEvent {
    Created,
    Edited,
    Submitted,
    Withdrawn,
    Approved,
    Rejected,
    Reopened,
    LinkedCr,
    UnlinkedCr,
}

/// Where a pipeline stands from design to production.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPipelineStage {
    /// A design covers it (any state but `in_review`) and it is not deployed.
    Designing,
    InReview,
    Deployed,
    Failing,
}

/// A design in short, embedded in change requests and the pipeline list.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignRefDto {
    pub name: String,
    pub title: String,
    pub state: DbtDesignState,
    pub project_id: Uuid,
    #[schema(required = true)]
    pub approved_revision: Option<i32>,
    #[schema(required = true)]
    pub approved_by: Option<DbtUserRef>,
    #[schema(required = true)]
    pub approved_at: Option<DateTime<Utc>>,
}

/// A change request that links a design.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignCrRef {
    pub number: i32,
    pub title: String,
    pub status: DbtChangeRequestStatus,
    /// Whether the merge gate's design requirement is met by this design (it is `approved`).
    /// `null` unless the project policy has the design gate enabled with `require: approved`;
    /// with `require: changed` the gate does not read the design's state.
    #[schema(required = true)]
    pub gate_met: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignListItemDto {
    pub project_id: Uuid,
    pub project_name: String,
    pub name: String,
    pub title: String,
    pub state: DbtDesignState,
    pub owners: Vec<DbtUserRef>,
    /// `null` once the user is deleted.
    #[schema(required = true)]
    pub author: Option<DbtUserRef>,
    #[schema(required = true)]
    pub deadline: Option<NaiveDate>,
    pub pipelines: Vec<String>,
    pub change_request_count: i32,
    #[schema(required = true)]
    pub latest_change_request: Option<DbtDesignCrRef>,
    pub current_revision: i32,
    #[schema(required = true)]
    pub approved_revision: Option<i32>,
    /// The design is `in_review` and the caller may decide on it.
    pub needs_my_decision: bool,
    pub updated_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

/// What the caller may do with a design right now; the server decides, the UI never re-derives it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignViewer {
    pub can_edit: bool,
    pub can_submit: bool,
    pub can_withdraw: bool,
    pub can_decide: bool,
    pub can_reopen: bool,
    pub can_delete: bool,
    pub can_comment: bool,
    /// Words for the disabled edit button.
    #[schema(required = true)]
    pub why_not_edit: Option<String>,
    /// Words for the disabled approve and reject buttons.
    #[schema(required = true)]
    pub why_not_decide: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignDetailDto {
    #[serde(flatten)]
    pub design: DbtDesignListItemDto,
    pub body_md: String,
    /// sha256 (hex) of `body_md` after `\r\n` became `\n`.
    pub content_sha: String,
    /// The revision of `body_md`: `current_revision`, or the one asked with `?revision=`.
    pub revision: i32,
    /// `docs/designs/<name>.md`: where Studio commits the export.
    pub path: String,
    #[schema(required = true)]
    pub submitted_revision: Option<i32>,
    #[schema(required = true)]
    pub submitted_by: Option<DbtUserRef>,
    #[schema(required = true)]
    pub approved_by: Option<DbtUserRef>,
    #[schema(required = true)]
    pub approved_at: Option<DateTime<Utc>>,
    #[schema(required = true)]
    pub rejected_reason: Option<String>,
    #[schema(required = true)]
    pub rejected_by: Option<DbtUserRef>,
    #[schema(required = true)]
    pub rejected_at: Option<DateTime<Utc>>,
    /// Every change request that links this design, newest first.
    pub change_requests: Vec<DbtDesignCrRef>,
    pub viewer: DbtDesignViewer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignCounts {
    pub draft: i32,
    pub in_review: i32,
    pub approved: i32,
    pub rejected: i32,
    pub needs_my_decision: i32,
}

/// One page of designs, most recently updated first. `counts` honour every filter except `state`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignPage {
    pub items: Vec<DbtDesignListItemDto>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
    pub counts: DbtDesignCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDesignCommentKind {
    Comment,
    Event,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignCommentDto {
    pub id: Uuid,
    pub kind: DbtDesignCommentKind,
    #[schema(required = true)]
    pub author: Option<DbtUserRef>,
    #[schema(required = true)]
    pub event: Option<DbtDesignEvent>,
    #[schema(required = true)]
    pub body_md: Option<String>,
    #[schema(required = true)]
    pub data: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

/// Comments and events, oldest first.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignCommentPage {
    pub items: Vec<DbtDesignCommentDto>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignHistoryItem {
    pub at: DateTime<Utc>,
    #[schema(required = true)]
    pub actor: Option<DbtUserRef>,
    pub event: DbtDesignEvent,
    #[schema(required = true)]
    pub revision: Option<i32>,
    #[schema(required = true)]
    pub content_sha: Option<String>,
    #[schema(required = true)]
    pub data: Option<serde_json::Value>,
}

/// The events of a design, newest first.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignHistoryPage {
    pub items: Vec<DbtDesignHistoryItem>,
    #[schema(required = true)]
    pub next_cursor: Option<String>,
}

/// The design as a file: YAML front matter (`title`, `state`, `owners`, `deadline`, `pipelines`,
/// `revision`) and the body. Studio commits it to `path`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignExportDto {
    pub path: String,
    pub content_md: String,
    /// sha256 of `content_md` (front matter and body). Not the `content_sha` of the design detail,
    /// which hashes the normalized body only.
    pub file_sha: String,
    pub state: DbtDesignState,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateDesignRequest {
    /// Slug, `^[a-z0-9][a-z0-9_-]{0,62}$`; `new` is reserved. Unique in the project.
    pub name: String,
    /// 1 to 200 characters.
    pub title: String,
    pub template: DbtDesignTemplate,
    /// Workspace members, at most 10. Default: the caller.
    pub owners: Option<Vec<Uuid>>,
    pub deadline: Option<NaiveDate>,
    /// Pipeline names, at most 50; free text.
    pub pipelines: Option<Vec<String>>,
    /// Replaces the template text when present (up to 262144 bytes).
    pub body_md: Option<String>,
}

/// Reads "absent" as `None` and an explicit `null` as `Some(None)`.
pub(crate) fn present<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// Fields that are absent stay unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtUpdateDesignRequest {
    /// The `current_revision` the caller edited; another one is `design_stale`.
    pub base_revision: i32,
    pub title: Option<String>,
    pub body_md: Option<String>,
    pub owners: Option<Vec<Uuid>>,
    /// `null` clears the deadline.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<NaiveDate>)]
    pub deadline: Option<Option<NaiveDate>>,
    pub pipelines: Option<Vec<String>>,
}

/// Body of submit, withdraw and reopen: an empty object, or no body.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtDesignActionRequest {}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtApproveDesignRequest {
    /// Up to 2000 characters; saved as a comment.
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRejectDesignRequest {
    /// 1 to 2000 characters; also saved as a comment.
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateDesignCommentRequest {
    /// 1 to 10000 characters.
    pub body_md: String,
}
