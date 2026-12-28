//! S5 wire types: the edit lease, the live stream, comments and mentions
//! (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §9.2, frozen by task B1).
//!
//! Names follow §9.2 exactly; the frontend codes against them. The inline objects of §9.2
//! (`holder`, `handover`, `can`, `resolved`, …) get their own schema names here, because
//! utoipa and the generated client need one.
//!
//! Request bodies refuse unknown fields (§9). `lease_id` is a capability of the client that
//! holds the lease: it is only in [`EditGrant`], [`EditHold`] and [`EditAnswer`], never in
//! [`EditState`], which every reader receives.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

/// A person as others see them; `name` is `"Former user"` when the account is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Person {
    pub id: Uuid,
    pub name: String,
}

/// One browser tab: the client id it made up when it opened the workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditClient {
    pub client: Uuid,
}

/// The holder's tab proving it holds the lease (renew, release).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditHold {
    pub client: Uuid,
    pub lease_id: Uuid,
}

/// The holder's answer to a request for control.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditAnswer {
    pub client: Uuid,
    pub lease_id: Uuid,
    pub give: bool,
}

/// Printed with `lease_id` redacted: it is a capability and must reach no log.
impl std::fmt::Debug for EditHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditHold")
            .field("client", &self.client)
            .field("lease_id", &"<redacted>")
            .finish()
    }
}

/// Printed with `lease_id` redacted.
impl std::fmt::Debug for EditAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditAnswer")
            .field("client", &self.client)
            .field("lease_id", &"<redacted>")
            .field("give", &self.give)
            .finish()
    }
}

/// Printed with `lease_id` redacted.
impl std::fmt::Debug for EditGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditGrant")
            .field("lease_id", &"<redacted>")
            .field("renew_every_ms", &self.renew_every_ms)
            .field("state", &self.state)
            .finish()
    }
}

/// Control was granted: the lease id goes only to this tab.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditGrant {
    pub lease_id: Uuid,
    #[schema(minimum = 0)]
    pub renew_every_ms: u64,
    pub state: EditState,
}

/// Who holds the lease, as this receiver sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditStatus {
    Free,
    Held,
    Reserved,
}

/// The holder of the lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditHolder {
    pub user: Person,
    /// The receiver is the holder.
    pub you: bool,
    /// The receiver's own tab holds it.
    pub this_client: bool,
}

/// Why control is moving.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HandoverReason {
    TakeOver,
    Request,
    OwnTab,
}

/// Control is moving to someone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditHandover {
    pub to: Person,
    pub this_client: bool,
    pub reason: HandoverReason,
    /// The receiver may call `start`.
    pub ready: bool,
    #[schema(minimum = 0)]
    pub remaining_ms: u64,
}

/// What the receiver may do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditCan {
    pub edit: bool,
    pub take_over: bool,
    pub comment: bool,
}

/// How a workbook is edited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditMode {
    /// One person at a time, who holds the lease.
    #[default]
    Lease,
    /// Up to 20 people at a time; nobody holds anything.
    Coedit,
}

impl EditMode {
    fn is_lease(&self) -> bool {
        *self == Self::Lease
    }
}

/// The lease and the document counters, built per receiver. Never carries `lease_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditState {
    /// Absent when `lease`. In `coedit` the lease is not used: `status` is `free`, `holder`,
    /// `idle_ms` and `handover` are null, `requests` is empty and `can.take_over` false.
    #[serde(default, skip_serializing_if = "EditMode::is_lease")]
    pub mode: EditMode,
    pub status: EditStatus,
    #[schema(required = true)]
    pub holder: Option<EditHolder>,
    /// Until takeable; `0` = takeable now.
    #[schema(required = true, minimum = 0)]
    pub remaining_ms: Option<u64>,
    /// Set for the holder and their open askers only, else `null`.
    #[schema(required = true, minimum = 0)]
    pub idle_ms: Option<u64>,
    #[schema(required = true)]
    pub handover: Option<EditHandover>,
    /// Holder: all; asker: own; others: empty.
    pub requests: Vec<EditRequest>,
    pub can: EditCan,
    pub rev: i64,
    pub version: i64,
    pub layout_rev: i64,
    pub doc_rev: i64,
    #[schema(required = true)]
    pub refresh_point_at: Option<DateTime<Utc>>,
    #[schema(minimum = 0)]
    pub refresh_min_ms: u64,
}

/// An open request for control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditRequest {
    pub id: Uuid,
    pub user: Person,
    #[schema(minimum = 0)]
    pub expires_in_ms: u64,
    pub can_start: bool,
}

/// Where a new comment thread goes; tagged by `kind`. `r` and `c` are 0-based, as in `CellOp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommentAnchor {
    Cell {
        tab: String,
        #[schema(minimum = 0)]
        r: u32,
        #[schema(minimum = 0)]
        c: u32,
    },
    Row {
        tab: String,
        #[schema(minimum = 0)]
        r: u32,
    },
    TableRow {
        /// The connected table: its data tab key or object id.
        object: String,
        /// The open table's session; empty for a table that opened without one.
        session: String,
        /// One value per column of the table's row key, in its order.
        key: Vec<Option<String>>,
        #[schema(required = true)]
        column: Option<String>,
    },
}

/// `POST …/{id}/comments`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateThread {
    /// The `rev` the client saw when the place was picked.
    pub rev: i64,
    pub anchor: CommentAnchor,
    pub body: String,
    pub mentions: Vec<Uuid>,
}

/// A reply, or the new text of a comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CommentText {
    pub body: String,
    pub mentions: Vec<Uuid>,
}

/// `PUT …/comments/{thread}/resolved`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ThreadResolved {
    pub resolved: bool,
}

/// Who resolved a thread, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommentResolved {
    pub by: Person,
    pub at: DateTime<Utc>,
}

/// What the receiver may do with a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadCan {
    pub reply: bool,
    pub resolve: bool,
}

/// A comment thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommentThread {
    pub id: Uuid,
    pub anchor: ThreadPlace,
    #[schema(required = true)]
    pub resolved: Option<CommentResolved>,
    pub comments: Vec<Comment>,
    pub can: ThreadCan,
    pub created_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
}

/// The kind of place a thread sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommentKind {
    Cell,
    Row,
    TableRow,
}

/// Why a thread no longer sits on its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlaceDetached {
    LineDeleted,
    Overwritten,
    TabDeleted,
    Restored,
}

/// Where a thread sits now; a detached place is the last one it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadPlace {
    pub kind: CommentKind,
    pub tab: String,
    #[schema(required = true, minimum = 0)]
    pub r: Option<u32>,
    #[schema(required = true, minimum = 0)]
    pub c: Option<u32>,
    #[schema(required = true)]
    pub column: Option<String>,
    /// For a `table_row` thread: its row in this session's window order, if known.
    #[schema(required = true, minimum = 0)]
    pub row: Option<u64>,
    #[schema(required = true)]
    pub detached: Option<PlaceDetached>,
    /// For a `table_row` thread: the row's key, to find it among the rows the receiver has
    /// loaded. Only a person who sees the row gets the thread, so these are values they see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub key: Option<ThreadKey>,
}

/// The key columns of a `table_row` thread as they were when it was made, and their values as
/// text, in the same order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ThreadKey {
    pub columns: Vec<String>,
    pub values: Vec<String>,
}

/// What the receiver may do with a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommentCan {
    pub edit: bool,
    pub delete: bool,
}

/// One comment of a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Comment {
    pub id: Uuid,
    pub author: Person,
    pub body: String,
    pub mentions: Vec<Person>,
    pub created_at: DateTime<Utc>,
    #[schema(required = true)]
    pub edited_at: Option<DateTime<Utc>>,
    pub deleted: bool,
    pub can: CommentCan,
}

/// A page of threads. `open_count` leaves out `table_row` threads; on `…/comments/rows` it counts
/// the open threads of that table whose row the receiver sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommentPage {
    pub threads: Vec<CommentThread>,
    #[schema(required = true)]
    pub next: Option<String>,
    #[schema(minimum = 0)]
    pub open_count: u64,
    /// Only on `…/comments/rows`: the rows could not be looked up now, so `threads` is empty
    /// whether or not there are any. Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unavailable: bool,
}

/// The row key of a connected table; `columns` empty: not chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RowKey {
    pub columns: Vec<String>,
}

/// One person who can be mentioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MentionCandidate {
    pub id: Uuid,
    pub name: String,
    #[schema(required = true)]
    pub hint: Option<String>,
}

/// `GET …/{id}/mention-candidates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MentionCandidates {
    pub people: Vec<MentionCandidate>,
}

/// The workbook a mention is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MentionWorkbook {
    pub id: Uuid,
    pub name: String,
}

/// One mention of the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Mention {
    pub comment: Uuid,
    pub thread: Uuid,
    pub workbook: MentionWorkbook,
    pub author: Person,
    pub at: DateTime<Utc>,
    pub read: bool,
}

/// A page of the caller's mentions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MentionPage {
    pub mentions: Vec<Mention>,
    #[schema(required = true)]
    pub next: Option<String>,
    #[schema(minimum = 0)]
    pub unread_count: u64,
}

/// `POST /sheets/mentions/read`: these comments, or all when empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MarkMentionsRead {
    pub comments: Vec<Uuid>,
}

/// Data of the stream event `rev` (§9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StreamRev {
    pub rev: i64,
    pub version: i64,
    pub layout_rev: i64,
    pub doc_rev: i64,
    #[schema(minimum = 0)]
    pub refresh_min_ms: u64,
}

/// Data of the stream event `refresh` (§9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StreamRefresh {
    #[schema(required = true)]
    pub refresh_point_at: Option<DateTime<Utc>>,
}

/// Data of the stream event `bye` (§9.3); the stream ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StreamBye {
    #[schema(minimum = 0)]
    pub retry_ms: u64,
}

/// `?client=` of `GET …/{id}/edit` and `GET …/{id}/stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EditQuery {
    /// The tab's client id.
    pub client: Uuid,
}

/// Which threads `GET …/{id}/comments` lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    #[default]
    Open,
    Resolved,
    All,
}

/// `?status=&tab=&cursor=` of `GET …/{id}/comments`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CommentsQuery {
    /// `open` (default), `resolved` or `all`.
    #[param(inline)]
    pub status: Option<CommentStatus>,
    /// Only threads on this tab.
    pub tab: Option<String>,
    /// `next` of the previous page.
    pub cursor: Option<String>,
}

/// `?object=&session=` of `GET …/{id}/comments/rows`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RowCommentsQuery {
    /// The connected table: its data tab key or object id.
    pub object: String,
    /// The open table's session; empty for a table that opened without one. It gives `row`.
    pub session: String,
    /// `next` of the previous page.
    pub cursor: Option<String>,
}

/// `?q=` of `GET …/{id}/mention-candidates`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MentionCandidatesQuery {
    /// What the person typed after `@`.
    pub q: Option<String>,
}

/// `POST …/{id}/mention-candidates`: who can be mentioned on one row. Give the `anchor` of a new
/// comment or the `thread` of a reply. A body, because key values must not be in a URL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MentionCandidatesRequest {
    /// What the person typed after `@`.
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub anchor: Option<CommentAnchor>,
    #[serde(default)]
    pub thread: Option<Uuid>,
}

/// `?unread=&cursor=` of `GET /sheets/mentions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MentionsQuery {
    /// Only unread mentions.
    pub unread: Option<bool>,
    /// `next` of the previous page.
    pub cursor: Option<String>,
}
