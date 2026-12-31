//! Links between pull requests and issues (slice A10, T3b): the hook that runs inside
//! `change_store::apply_pr`, and the person link and unlink operations (routes 21 and 22).
//!
//! Every query names `workspace_id`. The hook runs under the locks of `apply_pr` (dbt project
//! `FOR SHARE`, change request `FOR UPDATE`); it locks the issues it reads in one statement
//! ordered by number (`FOR NO KEY UPDATE`) and reads everything again after acquiring them.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use egret_dbt_api::DbtPlanningCloseReason;
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::planning::branches::{NewBranch, CONFIRMED};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::store::{self, Actor};
use crate::planning::text::closes_in_text;

/// Up to 10 pull requests per issue.
pub const MAX_LINKS_PER_ISSUE: u32 = 10;
/// Up to 10 issues per pull request.
pub const MAX_LINKS_PER_PULL_REQUEST: u32 = 10;

/// How Egret heard that a pull request merged: the webhook's own merge message
/// (`pull_request`, action `closed`, `merged` true), or anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    MergeDelivery,
    Other,
}

/// What the stored row and the row being written say about a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrState {
    pub status: String,
    pub body: Option<String>,
    pub base: String,
}

/// Everything the hook knows about the pull request being written, under the locks of
/// `apply_pr` (project `FOR SHARE`, change request `FOR UPDATE`).
pub struct PrSeen<'a> {
    pub ws: Uuid,
    pub project: Uuid,
    pub cr: Uuid,
    pub number: i32,
    pub head: &'a str,
    pub default_branch: &'a str,
    pub old: Option<PrState>,
    pub new: PrState,
    pub heard: Heard,
    pub merged_by: Option<Uuid>,
}

async fn set_pending(
    tx: &mut PgConnection,
    ws: Uuid,
    cr: Uuid,
    pending: bool,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE dbt.change_requests cr SET plan_merge_pending = $2 \
           FROM dbt.projects p \
          WHERE cr.id = $1 AND cr.project_id = p.id AND p.workspace_id = $3",
    )
    .bind(cr)
    .bind(pending)
    .bind(ws)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn is_pending(tx: &mut PgConnection, ws: Uuid, cr: Uuid) -> Result<bool, StoreError> {
    let pending: bool = sqlx::query_scalar(
        "SELECT cr.plan_merge_pending FROM dbt.change_requests cr \
         JOIN dbt.projects p ON p.id = cr.project_id AND p.workspace_id = $2 \
         WHERE cr.id = $1",
    )
    .bind(cr)
    .bind(ws)
    .fetch_one(&mut *tx)
    .await?;
    Ok(pending)
}

async fn load_links(
    tx: &mut PgConnection,
    ws: Uuid,
    cr: Uuid,
) -> Result<Vec<(Uuid, String)>, StoreError> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT issue_id, source FROM dbt.plan_links \
         WHERE workspace_id = $1 AND change_request_id = $2",
    )
    .bind(ws)
    .bind(cr)
    .fetch_all(&mut *tx)
    .await?;
    Ok(rows)
}

async fn cr_event(
    tx: &mut PgConnection,
    ws: Uuid,
    project: Uuid,
    cr: Uuid,
    actor: Option<Uuid>,
    kind: &'static str,
    data: Value,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
         SELECT p.id, cr.id, $2, $3, $4 \
           FROM dbt.change_requests cr \
           JOIN dbt.projects p ON p.id = cr.project_id \
          WHERE cr.id = $1 AND cr.project_id = $5 AND p.workspace_id = $6",
    )
    .bind(cr)
    .bind(kind)
    .bind(actor)
    .bind(data)
    .bind(project)
    .bind(ws)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// The first pull request from `head` stored since `since`, as (row id, number, still open), locked
/// like `apply_pr` locks it: project `FOR SHARE`, change request `FOR UPDATE`. A fork's pull
/// request is never stored, so the branch is the repository's own.
pub(crate) async fn stored_pull_request(
    tx: &mut PgConnection,
    ws: Uuid,
    project: Uuid,
    head: &str,
    since: DateTime<Utc>,
) -> Result<Option<(Uuid, i32, bool)>, StoreError> {
    sqlx::query("SELECT 1 FROM dbt.projects WHERE id = $1 AND workspace_id = $2 FOR SHARE")
        .bind(project)
        .bind(ws)
        .execute(&mut *tx)
        .await?;
    let found = sqlx::query_as(
        "SELECT cr.id, cr.number, cr.status = 'open' FROM dbt.change_requests cr \
           JOIN dbt.projects p ON p.id = cr.project_id AND p.workspace_id = $1 \
          WHERE cr.project_id = $2 AND cr.head_branch = $3 AND cr.created_at >= $4 \
          ORDER BY cr.number LIMIT 1 FOR UPDATE OF cr",
    )
    .bind(ws)
    .bind(project)
    .bind(head)
    .bind(since)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(found)
}

/// Links the pull request `stored_pull_request` found, now that the branch is confirmed, and
/// drops the branch's row: it has done its work, as at the first sight in `on_pull_request`.
/// The caller holds the issue's lock. The limits of ten hold here too.
pub(crate) async fn link_confirmed_branch(
    tx: &mut PgConnection,
    new: &NewBranch,
    issue_number: i32,
    cr: Uuid,
    pr_number: i32,
    open: bool,
) -> Result<(), StoreError> {
    let (ws, project, issue) = (new.ws, new.project, new.issue);
    sqlx::query(
        "DELETE FROM dbt.plan_branches \
         WHERE workspace_id = $1 AND project_id = $2 AND name = $3 AND issue_id = $4",
    )
    .bind(ws)
    .bind(project)
    .bind(&new.name)
    .bind(issue)
    .execute(&mut *tx)
    .await?;
    // Only the first pull request of a branch links it, so one that was merged or closed
    // meanwhile has used the branch up.
    if !open {
        return Ok(());
    }
    let (issues_of_pr, prs_of_issue): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE change_request_id = $2), \
                count(DISTINCT change_request_id) FILTER (WHERE issue_id = $3) \
         FROM dbt.plan_links WHERE workspace_id = $1 \
           AND (change_request_id = $2 OR issue_id = $3)",
    )
    .bind(ws)
    .bind(cr)
    .bind(issue)
    .fetch_one(&mut *tx)
    .await?;
    if issues_of_pr >= i64::from(MAX_LINKS_PER_PULL_REQUEST)
        || prs_of_issue >= i64::from(MAX_LINKS_PER_ISSUE)
    {
        return Ok(());
    }
    // Its description may name the issue already: then both entries are written, once.
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dbt.plan_links \
          WHERE workspace_id = $1 AND issue_id = $2 AND change_request_id = $3)",
    )
    .bind(ws)
    .bind(issue)
    .bind(cr)
    .fetch_one(&mut *tx)
    .await?;
    let added = sqlx::query(
        "INSERT INTO dbt.plan_links \
           (issue_id, change_request_id, project_id, workspace_id, source, created_by) \
         VALUES ($1, $2, $3, $4, 'branch', NULL) \
         ON CONFLICT DO NOTHING",
    )
    .bind(issue)
    .bind(cr)
    .bind(project)
    .bind(ws)
    .execute(&mut *tx)
    .await?;
    if linked || added.rows_affected() == 0 {
        return Ok(());
    }
    store::event(
        &mut *tx,
        ws,
        issue,
        None,
        "pull_request_linked",
        json!({ "project_id": project, "change_request": pr_number }),
    )
    .await?;
    cr_event(
        &mut *tx,
        ws,
        project,
        cr,
        None,
        "issue_linked",
        json!({ "issue": issue_number }),
    )
    .await?;
    Ok(())
}

/// The hook of spec section 5 and 7.1, inside `apply_pr`'s transaction, right before commit.
pub async fn on_pull_request(tx: &mut PgConnection, seen: &PrSeen<'_>) -> Result<(), StoreError> {
    // 1. First sight and the mark of a merge heard without its merge message.
    let mut as_new = false;
    match &seen.old {
        None => {
            if seen.new.status == "merged" && seen.heard == Heard::Other {
                set_pending(&mut *tx, seen.ws, seen.cr, true).await?;
                return Ok(());
            }
            as_new = true;
        }
        Some(old) if old.status == "merged" => {
            if seen.heard == Heard::MergeDelivery && is_pending(&mut *tx, seen.ws, seen.cr).await? {
                set_pending(&mut *tx, seen.ws, seen.cr, false).await?;
                as_new = true;
            } else {
                return Ok(());
            }
        }
        Some(_) => {}
    }

    // 2. Text links are read again when the row is new, merging now, or its body or base
    // changed. Merging now recomputes after a default-branch change or rename.
    let base_is_default = seen.new.base == seen.default_branch;
    let merging_now = seen.new.status == "merged" && base_is_default;
    let recompute = as_new
        || merging_now
        || seen
            .old
            .as_ref()
            .is_some_and(|old| old.body != seen.new.body || old.base != seen.new.base);
    let wanted_order: Vec<Uuid> = if recompute && base_is_default {
        let numbers = seen
            .new
            .body
            .as_deref()
            .map(closes_in_text)
            .unwrap_or_default();
        if numbers.is_empty() {
            Vec::new()
        } else {
            let rows: Vec<(Uuid, i32)> = sqlx::query_as(
                "SELECT id, number FROM dbt.plan_issues \
                 WHERE workspace_id = $1 AND number = ANY($2) AND deleted_at IS NULL",
            )
            .bind(seen.ws)
            .bind(&numbers)
            .fetch_all(&mut *tx)
            .await?;
            numbers
                .iter()
                .filter_map(|n| {
                    rows.iter()
                        .find(|(_, number)| number == n)
                        .map(|(id, _)| *id)
                })
                .collect()
        }
    } else {
        Vec::new()
    };

    // First sight: a branch made for an issue links it, once. Its issue joins the lock
    // statement below; the row is deleted only after the issues are locked.
    let branch_candidate: Option<Uuid> = if as_new {
        let sql = format!(
            "SELECT b.issue_id FROM dbt.plan_branches b \
             WHERE b.workspace_id = $1 AND b.project_id = $2 AND b.name = $3 AND {CONFIRMED}"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(seen.ws)
            .bind(seen.project)
            .bind(seen.head)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };

    // 3. If nothing is wanted, removed or merged: stop, without a lock.
    let initial_links = load_links(&mut *tx, seen.ws, seen.cr).await?;
    let initial_desc: HashSet<Uuid> = initial_links
        .iter()
        .filter(|(_, source)| source == "description")
        .map(|(id, _)| *id)
        .collect();
    let wanted_set: HashSet<Uuid> = wanted_order.iter().copied().collect();
    let desc_changes = recompute && wanted_set != initial_desc;
    if !desc_changes && branch_candidate.is_none() && !merging_now {
        return Ok(());
    }

    // 4. Lock wanted, currently linked and removed issues in one statement; read again.
    let mut ids: Vec<Uuid> = Vec::new();
    for id in wanted_order
        .iter()
        .copied()
        .chain(initial_links.iter().map(|(id, _)| *id))
        .chain(branch_candidate)
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let locked = store::lock_issues(&mut *tx, seen.ws, &ids).await?;
    // The branch row is deleted after the issue locks, in the same order as issue delete.
    let branch_issue: Option<Uuid> = if branch_candidate.is_some() {
        let sql = format!(
            "DELETE FROM dbt.plan_branches b \
             WHERE b.workspace_id = $1 AND b.project_id = $2 AND b.name = $3 AND {CONFIRMED} \
             RETURNING b.issue_id"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(seen.ws)
            .bind(seen.project)
            .bind(seen.head)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    let live: HashMap<Uuid, i32> = locked.iter().map(|row| (row.id, row.number)).collect();

    let links = load_links(&mut *tx, seen.ws, seen.cr).await?;
    let mut current_any: HashSet<Uuid> = HashSet::new();
    let mut current_desc: HashSet<Uuid> = HashSet::new();
    let mut kept: HashSet<Uuid> = HashSet::new();
    for (issue, source) in links {
        if !live.contains_key(&issue) {
            continue;
        }
        current_any.insert(issue);
        if source == "description" {
            current_desc.insert(issue);
        } else {
            kept.insert(issue);
        }
    }
    let wanted_live: Vec<Uuid> = wanted_order
        .iter()
        .copied()
        .filter(|id| live.contains_key(id))
        .collect();
    let mut count_ids: Vec<Uuid> = wanted_live.clone();
    if let Some(bid) = branch_issue {
        if live.contains_key(&bid) && !count_ids.contains(&bid) {
            count_ids.push(bid);
        }
    }
    let other_counts: HashMap<Uuid, i64> = if count_ids.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as(
            "SELECT issue_id, count(DISTINCT change_request_id)::int8 \
             FROM dbt.plan_links \
             WHERE workspace_id = $1 AND issue_id = ANY($2) AND change_request_id <> $3 \
             GROUP BY issue_id",
        )
        .bind(seen.ws)
        .bind(&count_ids)
        .bind(seen.cr)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect()
    };

    // 5. Make the description rows equal to the wanted set and add the branch row, with the
    // limits of ten counted under the lock.
    let mut final_set: HashSet<Uuid>;
    let selected_desc: HashSet<Uuid>;
    if recompute {
        final_set = kept.clone();
        let mut selected = HashSet::new();
        for id in &wanted_live {
            if final_set.contains(id) {
                selected.insert(*id);
            } else if (final_set.len() as u32) < MAX_LINKS_PER_PULL_REQUEST
                && other_counts.get(id).copied().unwrap_or(0) < MAX_LINKS_PER_ISSUE as i64
            {
                final_set.insert(*id);
                selected.insert(*id);
            }
        }
        selected_desc = selected;
    } else {
        final_set = current_any.clone();
        selected_desc = current_desc.clone();
    }

    let mut branch_added: Option<Uuid> = None;
    if let Some(bid) = branch_issue {
        if live.contains_key(&bid) {
            let already = final_set.contains(&bid);
            let other = other_counts.get(&bid).copied().unwrap_or(0);
            if already
                || ((final_set.len() as u32) < MAX_LINKS_PER_PULL_REQUEST
                    && other < MAX_LINKS_PER_ISSUE as i64)
            {
                branch_added = Some(bid);
                final_set.insert(bid);
            }
        }
    }

    if recompute {
        let to_remove: Vec<Uuid> = current_desc
            .iter()
            .copied()
            .filter(|id| !selected_desc.contains(id))
            .collect();
        if !to_remove.is_empty() {
            sqlx::query(
                "DELETE FROM dbt.plan_links \
                 WHERE workspace_id = $1 AND change_request_id = $2 \
                   AND source = 'description' AND issue_id = ANY($3)",
            )
            .bind(seen.ws)
            .bind(seen.cr)
            .bind(&to_remove)
            .execute(&mut *tx)
            .await?;
        }
        for id in selected_desc
            .iter()
            .copied()
            .filter(|id| !current_desc.contains(id))
        {
            sqlx::query(
                "INSERT INTO dbt.plan_links \
                   (issue_id, change_request_id, project_id, workspace_id, source, created_by) \
                 VALUES ($1, $2, $3, $4, 'description', NULL) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(seen.cr)
            .bind(seen.project)
            .bind(seen.ws)
            .execute(&mut *tx)
            .await?;
        }
    }
    if let Some(bid) = branch_added {
        sqlx::query(
            "INSERT INTO dbt.plan_links \
               (issue_id, change_request_id, project_id, workspace_id, source, created_by) \
             VALUES ($1, $2, $3, $4, 'branch', NULL) \
             ON CONFLICT DO NOTHING",
        )
        .bind(bid)
        .bind(seen.cr)
        .bind(seen.project)
        .bind(seen.ws)
        .execute(&mut *tx)
        .await?;
    }

    // One pair event on each timeline when the pair appears or disappears.
    let mut appeared: Vec<Uuid> = final_set.difference(&current_any).copied().collect();
    appeared.sort_by_key(|id| live.get(id).copied().unwrap_or(i32::MAX));
    let mut disappeared: Vec<Uuid> = current_any.difference(&final_set).copied().collect();
    disappeared.sort_by_key(|id| live.get(id).copied().unwrap_or(i32::MAX));
    for id in appeared {
        let Some(&number) = live.get(&id) else {
            continue;
        };
        store::event(
            &mut *tx,
            seen.ws,
            id,
            None,
            "pull_request_linked",
            json!({ "project_id": seen.project, "change_request": seen.number }),
        )
        .await?;
        cr_event(
            &mut *tx,
            seen.ws,
            seen.project,
            seen.cr,
            None,
            "issue_linked",
            json!({ "issue": number }),
        )
        .await?;
    }
    for id in disappeared {
        let Some(&number) = live.get(&id) else {
            continue;
        };
        store::event(
            &mut *tx,
            seen.ws,
            id,
            None,
            "pull_request_unlinked",
            json!({ "project_id": seen.project, "change_request": seen.number }),
        )
        .await?;
        cr_event(
            &mut *tx,
            seen.ws,
            seen.project,
            seen.cr,
            None,
            "issue_unlinked",
            json!({ "issue": number }),
        )
        .await?;
    }

    // 6. A merge into the default branch closes every linked issue as completed.
    if merging_now {
        let mut linked: Vec<Uuid> = final_set.into_iter().collect();
        linked.sort_by_key(|id| live.get(id).copied().unwrap_or(i32::MAX));
        store::close(
            &mut *tx,
            seen.ws,
            &Actor::PullRequest {
                project: seen.project,
                change_request: seen.cr,
                number: seen.number,
                person: seen.merged_by,
            },
            &linked,
            DbtPlanningCloseReason::Completed,
        )
        .await?;
    }
    Ok(())
}

/// Locks the project (`FOR SHARE`), the pull request (`FOR UPDATE`) and the issue
/// (`FOR NO KEY UPDATE`) of a person link operation, in that order. Returns the internal ids
/// and the issue number; unknown, deleted and another workspace answer `NotFound`.
async fn lock_pair(
    tx: &mut PgConnection,
    ws: Uuid,
    project: Uuid,
    cr: i32,
    issue: i32,
) -> Result<(Uuid, Uuid, i32), StoreError> {
    let owned: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.projects WHERE id = $1 AND workspace_id = $2 FOR SHARE",
    )
    .bind(project)
    .bind(ws)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        return Err(StoreError::NotFound);
    }
    let cr_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.change_requests WHERE project_id = $1 AND number = $2 FOR UPDATE",
    )
    .bind(project)
    .bind(cr)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(cr_id) = cr_id else {
        return Err(StoreError::NotFound);
    };
    let issue_row: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, number FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL \
         FOR NO KEY UPDATE",
    )
    .bind(ws)
    .bind(issue)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((issue_id, number)) = issue_row else {
        return Err(StoreError::NotFound);
    };
    Ok((cr_id, issue_id, number))
}

/// Links a pull request to an issue by a person (`source = 'person'`), adding the link events
/// only when the pair is new. The counts of ten are read under the locks.
pub async fn link(
    tx: &mut PgConnection,
    ws: Uuid,
    project: Uuid,
    cr: i32,
    issue: i32,
    by: Uuid,
) -> Result<bool, StoreError> {
    let (cr_id, issue_id, issue_number) = lock_pair(&mut *tx, ws, project, cr, issue).await?;
    let sources: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT source FROM dbt.plan_links \
         WHERE workspace_id = $1 AND issue_id = $2 AND change_request_id = $3",
    )
    .bind(ws)
    .bind(issue_id)
    .bind(cr_id)
    .fetch_all(&mut *tx)
    .await?;
    let pair_is_new = sources.is_empty();
    if pair_is_new {
        let pr_count: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT issue_id)::int8 FROM dbt.plan_links \
             WHERE workspace_id = $1 AND change_request_id = $2",
        )
        .bind(ws)
        .bind(cr_id)
        .fetch_one(&mut *tx)
        .await?;
        if pr_count >= i64::from(MAX_LINKS_PER_PULL_REQUEST) {
            return Err(PlanError::TooMany {
                field: "issues",
                max: MAX_LINKS_PER_PULL_REQUEST,
            }
            .into());
        }
        let issue_count: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT change_request_id)::int8 FROM dbt.plan_links \
             WHERE workspace_id = $1 AND issue_id = $2",
        )
        .bind(ws)
        .bind(issue_id)
        .fetch_one(&mut *tx)
        .await?;
        if issue_count >= i64::from(MAX_LINKS_PER_ISSUE) {
            return Err(PlanError::TooMany {
                field: "pull_requests",
                max: MAX_LINKS_PER_ISSUE,
            }
            .into());
        }
    }
    let inserted = sqlx::query(
        "INSERT INTO dbt.plan_links \
           (issue_id, change_request_id, project_id, workspace_id, source, created_by) \
         VALUES ($1, $2, $3, $4, 'person', $5) ON CONFLICT DO NOTHING",
    )
    .bind(issue_id)
    .bind(cr_id)
    .bind(project)
    .bind(ws)
    .bind(by)
    .execute(&mut *tx)
    .await?;
    let inserted = inserted.rows_affected() > 0;
    if pair_is_new {
        store::event(
            &mut *tx,
            ws,
            issue_id,
            Some(by),
            "pull_request_linked",
            json!({ "project_id": project, "change_request": cr }),
        )
        .await?;
        cr_event(
            &mut *tx,
            ws,
            project,
            cr_id,
            Some(by),
            "issue_linked",
            json!({ "issue": issue_number }),
        )
        .await?;
    }
    Ok(inserted)
}

/// Removes the person and branch links of a pair. A link made by the description cannot be
/// removed here (`plan_link_from_description`) and nothing changes.
pub async fn unlink(
    tx: &mut PgConnection,
    ws: Uuid,
    project: Uuid,
    cr: i32,
    issue: i32,
    by: Uuid,
) -> Result<(), StoreError> {
    let (cr_id, issue_id, issue_number) = lock_pair(&mut *tx, ws, project, cr, issue).await?;
    let from_description: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
           SELECT 1 FROM dbt.plan_links \
            WHERE workspace_id = $1 AND issue_id = $2 AND change_request_id = $3 \
              AND source = 'description')",
    )
    .bind(ws)
    .bind(issue_id)
    .bind(cr_id)
    .fetch_one(&mut *tx)
    .await?;
    if from_description {
        return Err(PlanError::LinkFromDescription.into());
    }
    let removed = sqlx::query(
        "DELETE FROM dbt.plan_links \
         WHERE workspace_id = $1 AND issue_id = $2 AND change_request_id = $3 \
           AND source IN ('person', 'branch')",
    )
    .bind(ws)
    .bind(issue_id)
    .bind(cr_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if removed == 0 {
        return Err(StoreError::NotFound);
    }
    store::event(
        &mut *tx,
        ws,
        issue_id,
        Some(by),
        "pull_request_unlinked",
        json!({ "project_id": project, "change_request": cr }),
    )
    .await?;
    cr_event(
        &mut *tx,
        ws,
        project,
        cr_id,
        Some(by),
        "issue_unlinked",
        json!({ "issue": issue_number }),
    )
    .await?;
    Ok(())
}

/// Removes every link of this project's not-merged change requests and every branch row of the
/// project, writing one unlink event on each side for every pair that disappears. Called in the
/// project update's transaction when the repository URL moves to a different repository.
pub async fn detach_project_repository(
    tx: &mut PgConnection,
    ws: Uuid,
    project: Uuid,
    by: Uuid,
) -> Result<(), StoreError> {
    let crs: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, number FROM dbt.change_requests \
         WHERE project_id = $1 AND status <> 'merged' ORDER BY number FOR UPDATE",
    )
    .bind(project)
    .fetch_all(&mut *tx)
    .await?;
    let cr_ids: Vec<Uuid> = crs.iter().map(|(id, _)| *id).collect();
    if !cr_ids.is_empty() {
        let issue_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT issue_id FROM dbt.plan_links \
             WHERE workspace_id = $1 AND project_id = $2 AND change_request_id = ANY($3)",
        )
        .bind(ws)
        .bind(project)
        .bind(&cr_ids)
        .fetch_all(&mut *tx)
        .await?;
        if !issue_ids.is_empty() {
            store::lock_issues(&mut *tx, ws, &issue_ids).await?;
        }
        let pairs: Vec<(Uuid, i32, Uuid, i32)> = sqlx::query_as(
            "SELECT l.issue_id, i.number, l.change_request_id, c.number \
               FROM dbt.plan_links l \
               JOIN dbt.plan_issues i \
                 ON i.id = l.issue_id AND i.workspace_id = l.workspace_id \
               JOIN dbt.change_requests c \
                 ON c.id = l.change_request_id AND c.project_id = l.project_id \
              WHERE l.workspace_id = $1 AND l.project_id = $2 \
                AND l.change_request_id = ANY($3) AND i.deleted_at IS NULL \
              GROUP BY l.issue_id, i.number, l.change_request_id, c.number \
              ORDER BY i.number, c.number",
        )
        .bind(ws)
        .bind(project)
        .bind(&cr_ids)
        .fetch_all(&mut *tx)
        .await?;
        for (issue_id, issue_number, cr_id, cr_number) in pairs {
            store::event(
                &mut *tx,
                ws,
                issue_id,
                Some(by),
                "pull_request_unlinked",
                json!({ "project_id": project, "change_request": cr_number }),
            )
            .await?;
            cr_event(
                &mut *tx,
                ws,
                project,
                cr_id,
                Some(by),
                "issue_unlinked",
                json!({ "issue": issue_number }),
            )
            .await?;
        }
        sqlx::query(
            "DELETE FROM dbt.plan_links \
             WHERE workspace_id = $1 AND project_id = $2 AND change_request_id = ANY($3)",
        )
        .bind(ws)
        .bind(project)
        .bind(&cr_ids)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("DELETE FROM dbt.plan_branches WHERE workspace_id = $1 AND project_id = $2")
        .bind(ws)
        .bind(project)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
