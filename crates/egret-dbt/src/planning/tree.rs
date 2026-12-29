//! The tree rules of spec 4.3: one lock per workspace, at most 8 levels, at most 100
//! sub-issues, no cycle, no parent that is missing or deleted.
//!
//! [`lock_tree`] locks the workspace's row in `dbt.plan_workspaces` (creating it on first
//! use). [`TreeLock`] is the proof that a caller holds that lock; every tree read happens
//! after it, in a new statement (READ COMMITTED).

use sqlx::PgConnection;
use uuid::Uuid;

use crate::planning::errors::{PlanError, StoreError};

/// Levels of the tree; the top issue is level 1.
pub const MAX_LEVELS: i32 = 8;
/// Sub-issues of one parent.
pub const MAX_CHILDREN: i64 = 100;

/// Proof that `dbt.plan_workspaces` of the workspace is locked FOR UPDATE in this transaction.
pub struct TreeLock(());

/// Takes the workspace's tree lock: an upsert that creates the row on first use and locks it
/// until the transaction ends. Writers wait here, then read the tree afresh.
pub async fn lock_tree(tx: &mut PgConnection, ws: Uuid) -> Result<TreeLock, StoreError> {
    sqlx::query(
        "INSERT INTO dbt.plan_workspaces (workspace_id) VALUES ($1) \
         ON CONFLICT (workspace_id) DO UPDATE SET last_number = dbt.plan_workspaces.last_number",
    )
    .bind(ws)
    .execute(&mut *tx)
    .await?;
    Ok(TreeLock(()))
}

/// Checks that `issue` (none when creating it) may become a sub-issue of `parent`, under the
/// tree lock: the parent is live in this workspace, no cycle, the moved subtree stays within
/// 8 levels, and the parent stays within 100 sub-issues. Everything is read in new
/// statements after the lock.
pub async fn check_parent(
    tx: &mut PgConnection,
    _lock: &TreeLock,
    ws: Uuid,
    issue: Option<Uuid>,
    parent: Uuid,
) -> Result<(), StoreError> {
    // Unknown, deleted and another workspace answer the same (`plan_parent_not_found`).
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(parent)
    .fetch_optional(&mut *tx)
    .await?;
    if found.is_none() {
        return Err(PlanError::ParentNotFound.into());
    }

    // Walk from the new parent to the top: its level (top = 1) and whether the issue itself
    // is on the path (a cycle).
    let mut cur = parent;
    let mut level = 0i32;
    let mut visited: Vec<Uuid> = Vec::new();
    loop {
        if issue == Some(cur) || visited.contains(&cur) {
            return Err(PlanError::ParentCycle.into());
        }
        visited.push(cur);
        level += 1;
        if level > MAX_LEVELS {
            return Err(PlanError::DepthLimit.into());
        }
        let up: Option<Option<Uuid>> = sqlx::query_scalar(
            "SELECT parent_id FROM dbt.plan_issues \
             WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(ws)
        .bind(cur)
        .fetch_optional(&mut *tx)
        .await?;
        match up {
            None => return Err(PlanError::ParentNotFound.into()),
            Some(None) => break,
            Some(Some(next)) => cur = next,
        }
    }

    // The moved subtree (a new issue is one level) counts toward the 8 levels.
    let height = match issue {
        None => 1,
        Some(id) => subtree_height(&mut *tx, ws, id).await?,
    };
    if level + height > MAX_LEVELS {
        return Err(PlanError::DepthLimit.into());
    }

    // At most 100 live sub-issues per parent; the issue itself does not count.
    let children: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND parent_id = $2 AND deleted_at IS NULL \
           AND ($3::uuid IS NULL OR id <> $3)",
    )
    .bind(ws)
    .bind(parent)
    .bind(issue)
    .fetch_one(&mut *tx)
    .await?;
    if children >= MAX_CHILDREN {
        return Err(PlanError::ChildrenLimit.into());
    }
    Ok(())
}

/// Height of the live subtree below `root` (a leaf is 1). Bounded so a bad row cannot loop.
async fn subtree_height(tx: &mut PgConnection, ws: Uuid, root: Uuid) -> Result<i32, StoreError> {
    let height: Option<i32> = sqlx::query_scalar(
        "WITH RECURSIVE down AS ( \
           SELECT id, 1 AS depth FROM dbt.plan_issues \
            WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL \
           UNION ALL \
           SELECT c.id, d.depth + 1 FROM dbt.plan_issues c \
             JOIN down d ON c.parent_id = d.id \
            WHERE c.workspace_id = $1 AND c.deleted_at IS NULL AND d.depth < 64 \
         ) SELECT max(depth) FROM down",
    )
    .bind(ws)
    .bind(root)
    .fetch_one(&mut *tx)
    .await?;
    Ok(height.unwrap_or(1))
}
