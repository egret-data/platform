//! The planning store (slice A10, T2a): the one module that writes `dbt.plan_issues`,
//! `dbt.plan_assignees`, `dbt.plan_issue_labels`, `dbt.plan_timeline` and
//! `dbt.plan_workspaces`.
//!
//! Lock order (spec 4.3): `dbt.projects` -> `dbt.change_requests` -> `plan_workspaces` ->
//! issues in one statement ordered by number, `FOR NO KEY UPDATE`. After waiting for a lock
//! everything is read again in a new statement (READ COMMITTED). Every query names
//! `workspace_id`, also when it looks up by a unique id.

use chrono::{DateTime, Utc};
use egret_dbt_api::{DbtPlanningCloseReason, DbtPlanningIssueType, DbtPlanningStatus};
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::planning::errors::{PlanError, StoreError};
use crate::planning::mentioning;
use crate::planning::notices::{self, Target};
use crate::planning::{rules, tree};

/// Who closes or changes an issue: a person, or a merged pull request (with the person who
/// merged it in Egret, if any).
#[derive(Debug, Clone)]
pub enum Actor {
    User(Uuid),
    PullRequest {
        project: Uuid,
        change_request: Uuid,
        number: i32,
        person: Option<Uuid>,
    },
}

/// Fields of a new issue.
#[derive(Debug, Clone)]
pub struct NewIssue {
    pub title: String,
    pub description: String,
    pub r#type: Option<DbtPlanningIssueType>,
    /// `Done` creates a closed issue, closed as completed by `by`.
    pub status: DbtPlanningStatus,
    /// The number of the parent issue.
    pub parent: Option<i32>,
    pub milestone: Option<Uuid>,
    pub assignees: Vec<Uuid>,
    pub labels: Vec<Uuid>,
}

/// A partial update; `parent` and `milestone` are `Option<Option<_>>`: absent leaves them,
/// `Some(None)` removes them.
#[derive(Debug, Clone, Default)]
pub struct IssuePatch {
    pub title: Option<String>,
    pub description: Option<String>,
    /// Required with `title` or `description`.
    pub text_version: Option<i32>,
    pub r#type: Option<Option<DbtPlanningIssueType>>,
    pub status: Option<DbtPlanningStatus>,
    pub close_reason: Option<DbtPlanningCloseReason>,
    /// The number of the new parent.
    pub parent: Option<Option<i32>>,
    pub milestone: Option<Option<Uuid>>,
    /// Replaces the whole set.
    pub assignees: Option<Vec<Uuid>>,
    /// Replaces the whole set.
    pub labels: Option<Vec<Uuid>>,
}

/// The issue a write created or changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub id: Uuid,
    pub number: i32,
    /// The field names an update changed; empty for a create.
    pub changed: Vec<&'static str>,
}

/// Assignees of one issue.
pub const MAX_ASSIGNEES: usize = 10;
/// Labels of one issue.
pub const MAX_LABELS_PER_ISSUE: usize = 20;
/// Live issues of one workspace.
pub const MAX_ISSUES: i64 = 20_000;

/// A live issue row, as the store reads it after the locks.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct IssueRow {
    pub id: Uuid,
    pub number: i32,
    pub parent_id: Option<Uuid>,
    #[sqlx(rename = "type")]
    pub r#type: Option<String>,
    pub title: String,
    pub description: String,
    pub text_version: i32,
    pub status: String,
    pub close_reason: Option<String>,
    pub closed_at: Option<DateTime<Utc>>,
    pub closed_by: Option<Uuid>,
    pub milestone_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
}

const ISSUE_COLS: &str = "id, number, parent_id, type, title, description, text_version, \
                          status, close_reason, closed_at, closed_by, milestone_id, created_by";

pub(crate) fn status_of(s: &str) -> DbtPlanningStatus {
    match s {
        "in_progress" => DbtPlanningStatus::InProgress,
        "in_review" => DbtPlanningStatus::InReview,
        "done" => DbtPlanningStatus::Done,
        _ => DbtPlanningStatus::Todo,
    }
}

pub(crate) fn status_str(s: DbtPlanningStatus) -> &'static str {
    match s {
        DbtPlanningStatus::Todo => "todo",
        DbtPlanningStatus::InProgress => "in_progress",
        DbtPlanningStatus::InReview => "in_review",
        DbtPlanningStatus::Done => "done",
    }
}

pub(crate) fn close_reason_of(s: Option<&str>) -> Option<DbtPlanningCloseReason> {
    match s {
        Some("completed") => Some(DbtPlanningCloseReason::Completed),
        Some("not_planned") => Some(DbtPlanningCloseReason::NotPlanned),
        Some("duplicate") => Some(DbtPlanningCloseReason::Duplicate),
        _ => None,
    }
}

pub(crate) fn close_reason_str(r: DbtPlanningCloseReason) -> &'static str {
    match r {
        DbtPlanningCloseReason::Completed => "completed",
        DbtPlanningCloseReason::NotPlanned => "not_planned",
        DbtPlanningCloseReason::Duplicate => "duplicate",
    }
}

pub(crate) fn issue_type_of(s: Option<&str>) -> Option<DbtPlanningIssueType> {
    match s {
        Some("bug") => Some(DbtPlanningIssueType::Bug),
        Some("feature") => Some(DbtPlanningIssueType::Feature),
        Some("task") => Some(DbtPlanningIssueType::Task),
        _ => None,
    }
}

pub(crate) fn issue_type_str(t: DbtPlanningIssueType) -> &'static str {
    match t {
        DbtPlanningIssueType::Bug => "bug",
        DbtPlanningIssueType::Feature => "feature",
        DbtPlanningIssueType::Task => "task",
    }
}

pub fn distinct(ids: &[Uuid]) -> Vec<Uuid> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

/// Writes one event of an issue (`kind = 'event'`). `data` holds ids, numbers and from/to
/// values; the read adds names.
pub async fn event(
    tx: &mut PgConnection,
    ws: Uuid,
    issue: Uuid,
    actor: Option<Uuid>,
    event: &'static str,
    data: Value,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, actor, event, data) \
         VALUES ($1, $2, 'event', $3, $4, $5)",
    )
    .bind(issue)
    .bind(ws)
    .bind(actor)
    .bind(event)
    .bind(data)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Locks live issues of the workspace in one statement, ordered by number, `FOR NO KEY
/// UPDATE`; the returned rows are from the locking statement.
pub async fn lock_issues(
    tx: &mut PgConnection,
    ws: Uuid,
    ids: &[Uuid],
) -> Result<Vec<IssueRow>, StoreError> {
    let sql = format!(
        "SELECT {ISSUE_COLS} FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = ANY($2) AND deleted_at IS NULL \
         ORDER BY number \
         FOR NO KEY UPDATE"
    );
    let rows = sqlx::query_as::<_, IssueRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(ids.to_vec())
        .fetch_all(&mut *tx)
        .await?;
    Ok(rows)
}

async fn read_issue(
    tx: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
) -> Result<Option<IssueRow>, StoreError> {
    let sql = format!(
        "SELECT {ISSUE_COLS} FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL"
    );
    let row = sqlx::query_as::<_, IssueRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    Ok(row)
}

async fn issue_by_number(
    tx: &mut PgConnection,
    ws: Uuid,
    number: i32,
) -> Result<Option<Uuid>, StoreError> {
    let id = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(number)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(id)
}

async fn issue_number(
    tx: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
) -> Result<Option<i32>, StoreError> {
    let n = sqlx::query_scalar(
        "SELECT number FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(n)
}

async fn ensure_milestone(tx: &mut PgConnection, ws: Uuid, id: Uuid) -> Result<(), StoreError> {
    // Lock the milestone row so a concurrent close or delete either happens before this read
    // (and answers `milestone_not_found`) or waits until the issue write commits; never the
    // FK error or a closed milestone accepted from a stale read.
    let closed_at: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        "SELECT closed_at FROM dbt.plan_milestones WHERE workspace_id = $1 AND id = $2 \
         FOR SHARE",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match closed_at {
        Some(None) => Ok(()),
        _ => Err(PlanError::MilestoneNotFound.into()),
    }
}

async fn validate_labels(
    tx: &mut PgConnection,
    ws: Uuid,
    labels: &[Uuid],
) -> Result<(), StoreError> {
    let ids = distinct(labels);
    if ids.is_empty() {
        return Ok(());
    }
    let want = ids.len() as i64;
    // Lock the label rows (after the issues, in the lock order of spec 4.3): a concurrent
    // delete either happens before this read (and answers `label_not_found`) or waits until
    // the issue write commits; never the FK error or a dangling link.
    let found: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_labels WHERE workspace_id = $1 AND id = ANY($2) \
         ORDER BY id FOR SHARE",
    )
    .bind(ws)
    .bind(ids)
    .fetch_all(&mut *tx)
    .await?;
    if found.len() as i64 != want {
        return Err(PlanError::LabelNotFound.into());
    }
    Ok(())
}

/// Creates an issue under the tree lock: validates the parent, allocates the next number only
/// after the tree checks pass (so a refused create wastes no number), and writes its
/// assignees, labels and the parent's `sub_issue_added` event. `checked` are the assignee ids
/// the handler checked before opening the transaction; nothing else may be added.
pub async fn create(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    new: NewIssue,
    checked: &[Uuid],
) -> Result<Written, StoreError> {
    let title = rules::clean_title(&new.title)?;
    rules::check_description(&new.description)?;
    let assignees = distinct(&new.assignees);
    let labels = distinct(&new.labels);
    if assignees.len() > MAX_ASSIGNEES {
        return Err(PlanError::TooMany {
            field: "assignees",
            max: MAX_ASSIGNEES as u32,
        }
        .into());
    }
    if labels.len() > MAX_LABELS_PER_ISSUE {
        return Err(PlanError::TooMany {
            field: "labels",
            max: MAX_LABELS_PER_ISSUE as u32,
        }
        .into());
    }
    let lock = tree::lock_tree(&mut *tx, ws).await?;

    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND deleted_at IS NULL",
    )
    .bind(ws)
    .fetch_one(&mut *tx)
    .await?;
    if total >= MAX_ISSUES {
        return Err(PlanError::LimitReached.into());
    }

    let parent_id = match new.parent {
        None => None,
        Some(number) => {
            let Some(pid) = issue_by_number(&mut *tx, ws, number).await? else {
                return Err(PlanError::ParentNotFound.into());
            };
            tree::check_parent(&mut *tx, &lock, ws, None, pid).await?;
            Some(pid)
        }
    };
    if let Some(mid) = new.milestone {
        ensure_milestone(&mut *tx, ws, mid).await?;
    }
    validate_labels(&mut *tx, ws, &labels).await?;
    for uid in &assignees {
        if !checked.contains(uid) {
            return Err(PlanError::PersonNotAllowed.into());
        }
    }
    let mentions = mentioning::change("", &new.description)?;
    mentioning::all_checked(&mentions, by, checked)?;

    let (status, close_reason, closed_at, closed_by) = if new.status == DbtPlanningStatus::Done {
        (
            DbtPlanningStatus::Done,
            Some(DbtPlanningCloseReason::Completed),
            Some(Utc::now()),
            Some(by),
        )
    } else {
        (new.status, None, None, None)
    };

    let number: i32 = sqlx::query_scalar(
        "UPDATE dbt.plan_workspaces SET last_number = last_number + 1 \
         WHERE workspace_id = $1 RETURNING last_number",
    )
    .bind(ws)
    .fetch_one(&mut *tx)
    .await?;

    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_issues \
           (workspace_id, number, parent_id, type, title, description, status, \
            close_reason, closed_at, closed_by, milestone_id, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING id",
    )
    .bind(ws)
    .bind(number)
    .bind(parent_id)
    .bind(new.r#type.map(issue_type_str))
    .bind(&title)
    .bind(&new.description)
    .bind(status_str(status))
    .bind(close_reason.map(close_reason_str))
    .bind(closed_at)
    .bind(closed_by)
    .bind(new.milestone)
    .bind(by)
    .fetch_one(&mut *tx)
    .await?;

    for uid in &assignees {
        sqlx::query(
            "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(uid)
        .bind(ws)
        .execute(&mut *tx)
        .await?;
    }
    for lid in &labels {
        sqlx::query(
            "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(lid)
        .bind(ws)
        .execute(&mut *tx)
        .await?;
    }
    notices::assigned(&mut *tx, ws, id, by, &assignees).await?;
    notices::mention(&mut *tx, ws, Target::Issue(id), id, by, &mentions.added).await?;
    if let Some(pid) = parent_id {
        event(
            &mut *tx,
            ws,
            pid,
            Some(by),
            "sub_issue_added",
            json!({ "issue_id": id, "number": number }),
        )
        .await?;
    }
    Ok(Written {
        id,
        number,
        changed: Vec::new(),
    })
}

/// Changes a live issue under the tree lock: text (with `text_version`), status and reason,
/// type, milestone, parent, assignees and labels; one event per changed field. `checked` are
/// the added assignee ids the handler checked before opening the transaction; an assignee
/// added since then under the lock refuses the write rather than going unchecked.
pub async fn update(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    number: i32,
    patch: IssuePatch,
    checked: &[Uuid],
) -> Result<Written, StoreError> {
    if let Some(want) = &patch.assignees {
        if distinct(want).len() > MAX_ASSIGNEES {
            return Err(PlanError::TooMany {
                field: "assignees",
                max: MAX_ASSIGNEES as u32,
            }
            .into());
        }
    }
    if let Some(want) = &patch.labels {
        if distinct(want).len() > MAX_LABELS_PER_ISSUE {
            return Err(PlanError::TooMany {
                field: "labels",
                max: MAX_LABELS_PER_ISSUE as u32,
            }
            .into());
        }
    }
    let lock = tree::lock_tree(&mut *tx, ws).await?;
    let Some(id) = issue_by_number(&mut *tx, ws, number).await? else {
        return Err(StoreError::NotFound);
    };
    lock_issues(&mut *tx, ws, &[id]).await?;
    // After waiting for the locks everything is read again in a new statement.
    let Some(cur) = read_issue(&mut *tx, ws, id).await? else {
        return Err(StoreError::NotFound);
    };

    // Text: title (cleaned) and description are one version; a save needs the current one.
    let mut new_title = cur.title.clone();
    let mut new_description = cur.description.clone();
    let mut new_version = cur.text_version;
    if patch.title.is_some() || patch.description.is_some() {
        let Some(sent) = patch.text_version else {
            return Err(PlanError::Invalid(
                "text_version is required with title or description".into(),
            )
            .into());
        };
        if sent != cur.text_version {
            return Err(PlanError::Stale {
                current: json!({
                    "title": cur.title,
                    "description": cur.description,
                    "version": cur.text_version,
                }),
            }
            .into());
        }
        if let Some(t) = &patch.title {
            new_title = rules::clean_title(t)?;
        }
        if let Some(d) = &patch.description {
            rules::check_description(d)?;
            new_description = d.clone();
        }
        if new_title != cur.title || new_description != cur.description {
            new_version = cur.text_version + 1;
        }
    }
    let title_changed = new_title != cur.title;
    let description_changed = new_description != cur.description;
    let mentions = mentioning::change(&cur.description, &new_description)?;
    mentioning::all_checked(&mentions, by, checked)?;

    // Status, closing and reopening (spec section 5).
    let cur_status = status_of(&cur.status);
    let cur_reason = close_reason_of(cur.close_reason.as_deref());
    let change = rules::state_change((cur_status, cur_reason), patch.status, patch.close_reason)?;
    let mut new_status = cur_status;
    let mut new_reason = cur_reason;
    let mut closed_at = cur.closed_at;
    let mut closed_by = cur.closed_by;
    let status_event: Option<(&'static str, Value)> = match change {
        rules::StateChange::None => None,
        rules::StateChange::Move => {
            let to = patch.status.expect("Move has a sent status");
            new_status = to;
            Some((
                "status_changed",
                json!({ "from": status_str(cur_status), "to": status_str(to) }),
            ))
        }
        rules::StateChange::Close(reason) => {
            new_status = DbtPlanningStatus::Done;
            new_reason = Some(reason);
            closed_at = Some(Utc::now());
            closed_by = Some(by);
            Some(("closed", json!({ "reason": close_reason_str(reason) })))
        }
        rules::StateChange::Reopen => {
            let to = patch.status.expect("Reopen has a sent status");
            new_status = to;
            new_reason = None;
            closed_at = None;
            closed_by = None;
            Some(("reopened", json!({})))
        }
        rules::StateChange::Reason(reason) => {
            new_reason = Some(reason);
            Some(("closed", json!({ "reason": close_reason_str(reason) })))
        }
    };

    // Type.
    let cur_type = issue_type_of(cur.r#type.as_deref());
    let mut new_type = cur_type;
    let mut type_change: Option<(Option<DbtPlanningIssueType>, Option<DbtPlanningIssueType>)> =
        None;
    if let Some(want) = patch.r#type {
        if want != cur_type {
            type_change = Some((cur_type, want));
            new_type = want;
        }
    }

    // Milestone.
    let mut new_milestone = cur.milestone_id;
    let mut milestone_change: Option<(Option<Uuid>, Option<Uuid>)> = None;
    if let Some(want) = patch.milestone {
        if want != cur.milestone_id {
            if let Some(mid) = want {
                ensure_milestone(&mut *tx, ws, mid).await?;
            }
            milestone_change = Some((cur.milestone_id, want));
            new_milestone = want;
        }
    }

    // Parent.
    let mut new_parent = cur.parent_id;
    let mut parent_change: Option<(Option<Uuid>, Option<Uuid>)> = None;
    if let Some(want) = patch.parent {
        let new_parent_id = match want {
            None => None,
            Some(parent_number) => {
                let Some(pid) = issue_by_number(&mut *tx, ws, parent_number).await? else {
                    return Err(PlanError::ParentNotFound.into());
                };
                if pid == cur.id {
                    return Err(PlanError::ParentCycle.into());
                }
                if Some(pid) != cur.parent_id {
                    tree::check_parent(&mut *tx, &lock, ws, Some(cur.id), pid).await?;
                }
                Some(pid)
            }
        };
        if new_parent_id != cur.parent_id {
            parent_change = Some((cur.parent_id, new_parent_id));
            new_parent = new_parent_id;
        }
    }

    // Assignees and labels replace their sets.
    let mut assignee_changes: Option<(Vec<Uuid>, Vec<Uuid>)> = None;
    if let Some(want) = &patch.assignees {
        let want = distinct(want);
        let have: Vec<Uuid> = sqlx::query_scalar(
            "SELECT user_id FROM dbt.plan_assignees WHERE workspace_id = $1 AND issue_id = $2",
        )
        .bind(ws)
        .bind(cur.id)
        .fetch_all(&mut *tx)
        .await?;
        let added: Vec<Uuid> = want.iter().copied().filter(|u| !have.contains(u)).collect();
        let removed: Vec<Uuid> = have.iter().copied().filter(|u| !want.contains(u)).collect();
        if !added.is_empty() || !removed.is_empty() {
            for uid in &added {
                if !checked.contains(uid) {
                    return Err(PlanError::PersonNotAllowed.into());
                }
            }
            assignee_changes = Some((added, removed));
        }
    }
    let mut label_changes: Option<(Vec<Uuid>, Vec<Uuid>)> = None;
    if let Some(want) = &patch.labels {
        let want = distinct(want);
        validate_labels(&mut *tx, ws, &want).await?;
        let have: Vec<Uuid> = sqlx::query_scalar(
            "SELECT label_id FROM dbt.plan_issue_labels WHERE workspace_id = $1 AND issue_id = $2",
        )
        .bind(ws)
        .bind(cur.id)
        .fetch_all(&mut *tx)
        .await?;
        let added: Vec<Uuid> = want.iter().copied().filter(|l| !have.contains(l)).collect();
        let removed: Vec<Uuid> = have.iter().copied().filter(|l| !want.contains(l)).collect();
        if !added.is_empty() || !removed.is_empty() {
            label_changes = Some((added, removed));
        }
    }

    let rows_changed = assignee_changes.is_some() || label_changes.is_some();
    let columns_changed = new_title != cur.title
        || new_description != cur.description
        || new_version != cur.text_version
        || new_type != cur_type
        || new_status != cur_status
        || new_reason != cur_reason
        || new_parent != cur.parent_id
        || new_milestone != cur.milestone_id;

    if columns_changed || rows_changed {
        sqlx::query(
            "UPDATE dbt.plan_issues SET \
               type = $3, title = $4, description = $5, text_version = $6, \
               status = $7, close_reason = $8, closed_at = $9, closed_by = $10, \
               parent_id = $11, milestone_id = $12, updated_at = now() \
             WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(ws)
        .bind(cur.id)
        .bind(new_type.map(issue_type_str))
        .bind(&new_title)
        .bind(&new_description)
        .bind(new_version)
        .bind(status_str(new_status))
        .bind(new_reason.map(close_reason_str))
        .bind(closed_at)
        .bind(closed_by)
        .bind(new_parent)
        .bind(new_milestone)
        .execute(&mut *tx)
        .await?;
    }

    let assignees_changed = assignee_changes.is_some();
    let labels_changed = label_changes.is_some();
    if let Some((added, removed)) = assignee_changes {
        notices::unassigned(&mut *tx, cur.id, &removed).await?;
        notices::assigned(&mut *tx, ws, cur.id, by, &added).await?;
        for uid in removed {
            sqlx::query(
                "DELETE FROM dbt.plan_assignees \
                 WHERE workspace_id = $1 AND issue_id = $2 AND user_id = $3",
            )
            .bind(ws)
            .bind(cur.id)
            .bind(uid)
            .execute(&mut *tx)
            .await?;
            event(
                &mut *tx,
                ws,
                cur.id,
                Some(by),
                "unassigned",
                json!({ "user_id": uid }),
            )
            .await?;
        }
        for uid in added {
            sqlx::query(
                "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) \
                 VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            )
            .bind(cur.id)
            .bind(uid)
            .bind(ws)
            .execute(&mut *tx)
            .await?;
            event(
                &mut *tx,
                ws,
                cur.id,
                Some(by),
                "assigned",
                json!({ "user_id": uid }),
            )
            .await?;
        }
    }
    notices::unmention(&mut *tx, cur.id, &mentions.removed).await?;
    notices::mention(
        &mut *tx,
        ws,
        Target::Issue(cur.id),
        cur.id,
        by,
        &mentions.added,
    )
    .await?;
    if let Some((added, removed)) = label_changes {
        for lid in removed {
            sqlx::query(
                "DELETE FROM dbt.plan_issue_labels \
                 WHERE workspace_id = $1 AND issue_id = $2 AND label_id = $3",
            )
            .bind(ws)
            .bind(cur.id)
            .bind(lid)
            .execute(&mut *tx)
            .await?;
            event(
                &mut *tx,
                ws,
                cur.id,
                Some(by),
                "unlabeled",
                json!({ "label_id": lid }),
            )
            .await?;
        }
        for lid in added {
            sqlx::query(
                "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
                 VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            )
            .bind(cur.id)
            .bind(lid)
            .bind(ws)
            .execute(&mut *tx)
            .await?;
            event(
                &mut *tx,
                ws,
                cur.id,
                Some(by),
                "labeled",
                json!({ "label_id": lid }),
            )
            .await?;
        }
    }

    if title_changed {
        event(
            &mut *tx,
            ws,
            cur.id,
            Some(by),
            "renamed",
            json!({ "from": cur.title, "to": new_title }),
        )
        .await?;
    }
    if description_changed {
        event(
            &mut *tx,
            ws,
            cur.id,
            Some(by),
            "description_edited",
            json!({ "from": cur.text_version, "to": new_version }),
        )
        .await?;
    }
    if let Some((from, to)) = type_change {
        event(
            &mut *tx,
            ws,
            cur.id,
            Some(by),
            "type_changed",
            json!({ "from": from.map(issue_type_str), "to": to.map(issue_type_str) }),
        )
        .await?;
    }
    if let Some((from, to)) = milestone_change {
        event(
            &mut *tx,
            ws,
            cur.id,
            Some(by),
            "milestone_changed",
            json!({ "from": from, "to": to }),
        )
        .await?;
    }
    if let Some((ev, data)) = status_event {
        event(&mut *tx, ws, cur.id, Some(by), ev, data).await?;
    }
    if let Some((from, to)) = parent_change {
        let from_number = match from {
            None => None,
            Some(pid) => issue_number(&mut *tx, ws, pid).await?,
        };
        let to_number = match to {
            None => None,
            Some(pid) => issue_number(&mut *tx, ws, pid).await?,
        };
        event(
            &mut *tx,
            ws,
            cur.id,
            Some(by),
            "parent_changed",
            json!({ "from": from_number, "to": to_number }),
        )
        .await?;
        if let Some(old) = from {
            event(
                &mut *tx,
                ws,
                old,
                Some(by),
                "sub_issue_removed",
                json!({ "issue_id": cur.id, "number": cur.number }),
            )
            .await?;
        }
        if let Some(new) = to {
            event(
                &mut *tx,
                ws,
                new,
                Some(by),
                "sub_issue_added",
                json!({ "issue_id": cur.id, "number": cur.number }),
            )
            .await?;
        }
    }

    let mut changed: Vec<&'static str> = Vec::new();
    if title_changed {
        changed.push("title");
    }
    if description_changed {
        changed.push("description");
    }
    if type_change.is_some() {
        changed.push("type");
    }
    match change {
        rules::StateChange::None => {}
        rules::StateChange::Move => changed.push("status"),
        rules::StateChange::Close(_) => changed.extend(["status", "close_reason"]),
        rules::StateChange::Reopen => changed.extend(["status", "close_reason"]),
        rules::StateChange::Reason(_) => changed.push("close_reason"),
    }
    if milestone_change.is_some() {
        changed.push("milestone");
    }
    if parent_change.is_some() {
        changed.push("parent");
    }
    if assignees_changed {
        changed.push("assignees");
    }
    if labels_changed {
        changed.push("labels");
    }

    Ok(Written {
        id: cur.id,
        number: cur.number,
        changed,
    })
}

/// Closes the live issues of `issues` that are still open, as `reason`; an already closed
/// issue keeps its reason and gets no second event. Returns the numbers closed, by number.
pub async fn close(
    tx: &mut PgConnection,
    ws: Uuid,
    actor: &Actor,
    issues: &[Uuid],
    reason: DbtPlanningCloseReason,
) -> Result<Vec<i32>, StoreError> {
    if issues.is_empty() {
        return Ok(Vec::new());
    }
    lock_issues(&mut *tx, ws, issues).await?;
    // After waiting for the lock, read again in a new statement.
    let sql = format!(
        "SELECT {ISSUE_COLS} FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = ANY($2) AND deleted_at IS NULL \
         ORDER BY number"
    );
    let rows = sqlx::query_as::<_, IssueRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(issues.to_vec())
        .fetch_all(&mut *tx)
        .await?;
    let (actor_id, closed_by, data) = match actor {
        Actor::User(u) => (
            Some(*u),
            Some(*u),
            json!({ "reason": close_reason_str(reason) }),
        ),
        Actor::PullRequest {
            project,
            number,
            person,
            ..
        } => (
            *person,
            *person,
            json!({
                "reason": close_reason_str(reason),
                "project_id": project,
                "change_request": number,
            }),
        ),
    };
    let mut closed = Vec::new();
    for row in rows {
        if status_of(&row.status) == DbtPlanningStatus::Done {
            continue;
        }
        sqlx::query(
            "UPDATE dbt.plan_issues SET status = 'done', close_reason = $3, \
               closed_at = now(), closed_by = $4, updated_at = now() \
             WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(ws)
        .bind(row.id)
        .bind(close_reason_str(reason))
        .bind(closed_by)
        .execute(&mut *tx)
        .await?;
        event(&mut *tx, ws, row.id, actor_id, "closed", data.clone()).await?;
        closed.push(row.number);
    }
    Ok(closed)
}

/// Names the person whose Egret merge succeeded on the issues that merge already closed
/// without a name (the webhook's write came first): fills the empty actor of their `closed`
/// event and `closed_by`. Issues already named are untouched, so running it after a merge
/// that named them is a no-op.
pub async fn name_merger(
    pool: &sqlx::PgPool,
    ws: Uuid,
    project: Uuid,
    number: i32,
    by: Uuid,
) -> Result<(), StoreError> {
    let mut tx = pool.begin().await?;
    let project = project.to_string();
    let number = number.to_string();
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT DISTINCT i.id, i.number FROM dbt.plan_timeline t \
           JOIN dbt.plan_issues i \
             ON i.id = t.issue_id AND i.workspace_id = t.workspace_id \
          WHERE t.workspace_id = $1 AND t.kind = 'event' AND t.event = 'closed' \
            AND t.actor IS NULL \
            AND t.data->>'project_id' = $2 AND t.data->>'change_request' = $3 \
            AND i.deleted_at IS NULL AND i.status = 'done' AND i.closed_by IS NULL \
          ORDER BY i.number",
    )
    .bind(ws)
    .bind(&project)
    .bind(&number)
    .fetch_all(&mut *tx)
    .await?;
    let ids: Vec<Uuid> = rows.into_iter().map(|(id, _)| id).collect();
    if ids.is_empty() {
        tx.commit().await?;
        return Ok(());
    }
    lock_issues(&mut tx, ws, &ids).await?;
    sqlx::query(
        "UPDATE dbt.plan_timeline t SET actor = $4 \
           FROM dbt.plan_issues i \
          WHERE t.issue_id = i.id AND t.workspace_id = i.workspace_id \
            AND i.workspace_id = $1 AND i.id = ANY($5) \
            AND i.deleted_at IS NULL AND i.status = 'done' AND i.closed_by IS NULL \
            AND t.kind = 'event' AND t.event = 'closed' AND t.actor IS NULL \
            AND t.data->>'project_id' = $2 AND t.data->>'change_request' = $3",
    )
    .bind(ws)
    .bind(&project)
    .bind(&number)
    .bind(by)
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE dbt.plan_issues SET closed_by = $3 \
          WHERE workspace_id = $1 AND id = ANY($2) AND deleted_at IS NULL \
            AND status = 'done' AND closed_by IS NULL",
    )
    .bind(ws)
    .bind(&ids)
    .bind(by)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Comments of one issue (every row, deleted tombstones included).
pub const MAX_COMMENTS_PER_ISSUE: i64 = 2_000;

/// A comment row as the store returns it, with its issue's number for audit rows.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CommentRow {
    pub id: Uuid,
    pub issue_id: Uuid,
    pub issue_number: i32,
    pub actor: Option<Uuid>,
    pub body_md: Option<String>,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
}

const COMMENT_SELECT: &str = "SELECT t.id, t.issue_id, i.number AS issue_number, t.actor, \
                                      t.body_md, t.created_at, t.edited_at \
                               FROM dbt.plan_timeline t \
                               JOIN dbt.plan_issues i \
                                 ON i.id = t.issue_id AND i.workspace_id = t.workspace_id";

async fn lock_comment(tx: &mut PgConnection, ws: Uuid, id: Uuid) -> Result<CommentRow, StoreError> {
    let sql = format!(
        "{COMMENT_SELECT} WHERE t.workspace_id = $1 AND t.id = $2 \
         AND t.kind = 'comment' AND t.deleted_at IS NULL AND i.deleted_at IS NULL \
         FOR UPDATE OF t"
    );
    let row = sqlx::query_as::<_, CommentRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    row.ok_or(StoreError::NotFound)
}

/// Adds a comment to a live issue under the issue's row lock, so two writers cannot pass
/// the 2,000-comment limit together. The issue may be closed. `body_md` is checked first.
pub async fn create_comment(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    number: i32,
    body_md: String,
    checked: &[Uuid],
) -> Result<CommentRow, StoreError> {
    rules::check_comment(&body_md)?;
    let mentions = mentioning::change("", &body_md)?;
    mentioning::all_checked(&mentions, by, checked)?;
    let issue: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, number FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL \
         FOR NO KEY UPDATE",
    )
    .bind(ws)
    .bind(number)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((issue_id, issue_number)) = issue else {
        return Err(StoreError::NotFound);
    };
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_timeline \
         WHERE workspace_id = $1 AND issue_id = $2 AND kind = 'comment'",
    )
    .bind(ws)
    .bind(issue_id)
    .fetch_one(&mut *tx)
    .await?;
    if count >= MAX_COMMENTS_PER_ISSUE {
        return Err(PlanError::LimitReached.into());
    }
    let (id, created_at): (Uuid, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, actor, body_md) \
         VALUES ($1, $2, 'comment', $3, $4) RETURNING id, created_at",
    )
    .bind(issue_id)
    .bind(ws)
    .bind(by)
    .bind(&body_md)
    .fetch_one(&mut *tx)
    .await?;
    let target = Target::Issue(issue_id);
    notices::mention(&mut *tx, ws, target, id, by, &mentions.added).await?;
    Ok(CommentRow {
        id,
        issue_id,
        issue_number,
        actor: Some(by),
        body_md: Some(body_md),
        created_at,
        edited_at: None,
    })
}

/// Edits a live comment: only its author may. The row is locked while it is checked and written.
pub async fn update_comment(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    id: Uuid,
    body_md: String,
    checked: &[Uuid],
) -> Result<CommentRow, StoreError> {
    rules::check_comment(&body_md)?;
    let cur = lock_comment(&mut *tx, ws, id).await?;
    if cur.actor != Some(by) {
        return Err(PlanError::NotAuthor.into());
    }
    let old = cur.body_md.as_deref().unwrap_or_default();
    let mentions = mentioning::change(old, &body_md)?;
    mentioning::all_checked(&mentions, by, checked)?;
    let edited_at: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE dbt.plan_timeline SET body_md = $3, edited_at = now() \
         WHERE workspace_id = $1 AND id = $2 RETURNING edited_at",
    )
    .bind(ws)
    .bind(id)
    .bind(&body_md)
    .fetch_one(&mut *tx)
    .await?;
    notices::unmention(&mut *tx, id, &mentions.removed).await?;
    let target = Target::Issue(cur.issue_id);
    notices::mention(&mut *tx, ws, target, id, by, &mentions.added).await?;
    Ok(CommentRow {
        body_md: Some(body_md),
        edited_at: Some(edited_at),
        ..cur
    })
}

/// Deletes a live comment: its author or someone with `dbt:manage` (passed as `manages`).
/// The row keeps its place; its text is removed from the database too.
pub async fn delete_comment(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    id: Uuid,
    manages: bool,
) -> Result<CommentRow, StoreError> {
    let cur = lock_comment(&mut *tx, ws, id).await?;
    if cur.actor != Some(by) && !manages {
        return Err(PlanError::NotAuthor.into());
    }
    sqlx::query(
        "UPDATE dbt.plan_timeline SET deleted_at = now(), body_md = NULL \
         WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    notices::remove_text(&mut *tx, id).await?;
    Ok(CommentRow {
        body_md: None,
        ..cur
    })
}

/// Soft-deletes a live issue: its sub-issues become top issues (with an event on each), its
/// parent loses a sub-issue, its links, branches, assignees, labels and milestone are
/// removed. The row's number is not reused.
pub async fn delete(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    number: i32,
) -> Result<(), StoreError> {
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let Some(id) = issue_by_number(&mut *tx, ws, number).await? else {
        return Err(StoreError::NotFound);
    };
    // Lock the issue, its parent and its children in ONE statement ordered by number, as
    // `close()` locks its issues, so the two writers can never wait on each other's rows in
    // opposite order (40P01). Under the tree lock the parent and child set cannot move.
    let old_parent: Option<Uuid> = sqlx::query_scalar(
        "SELECT parent_id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    let child_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND parent_id = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mut to_lock = vec![id];
    to_lock.extend(old_parent);
    to_lock.extend(child_ids);
    lock_issues(&mut *tx, ws, &to_lock).await?;
    // After waiting for the locks everything is read again in a new statement.
    let Some(cur) = read_issue(&mut *tx, ws, id).await? else {
        return Err(StoreError::NotFound);
    };

    let children: Vec<(Uuid, i32)> = sqlx::query_as(
        "UPDATE dbt.plan_issues SET parent_id = NULL, updated_at = now() \
         WHERE workspace_id = $1 AND parent_id = $2 AND deleted_at IS NULL \
         RETURNING id, number",
    )
    .bind(ws)
    .bind(cur.id)
    .fetch_all(&mut *tx)
    .await?;
    for (child_id, _) in &children {
        event(
            &mut *tx,
            ws,
            *child_id,
            Some(by),
            "parent_changed",
            json!({ "from": cur.number, "to": null }),
        )
        .await?;
    }

    if let Some(old_parent) = cur.parent_id {
        event(
            &mut *tx,
            ws,
            old_parent,
            Some(by),
            "sub_issue_removed",
            json!({ "issue_id": cur.id, "number": cur.number }),
        )
        .await?;
    }

    for sql in [
        "DELETE FROM dbt.plan_links WHERE workspace_id = $1 AND issue_id = $2",
        "DELETE FROM dbt.plan_branches WHERE workspace_id = $1 AND issue_id = $2",
        "DELETE FROM dbt.plan_assignees WHERE workspace_id = $1 AND issue_id = $2",
        "DELETE FROM dbt.plan_issue_labels WHERE workspace_id = $1 AND issue_id = $2",
    ] {
        sqlx::query(sql)
            .bind(ws)
            .bind(cur.id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE dbt.plan_issues SET deleted_at = now(), parent_id = NULL, \
           milestone_id = NULL, updated_at = now() \
         WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(cur.id)
    .execute(&mut *tx)
    .await?;
    notices::remove_issue(&mut *tx, cur.id).await?;
    Ok(())
}
