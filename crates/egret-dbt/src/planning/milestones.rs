//! Milestones of the planning slice (spec 9.1 operations 16 to 19): the store writes
//! `dbt.plan_milestones` and clears `dbt.plan_issues.milestone_id`.
//!
//! Lock order (spec 4.3): `plan_workspaces` first, then the issues by number, then the
//! milestone. Every query names `workspace_id`, also when it looks up by a unique id.

use chrono::{DateTime, NaiveDate, Utc};
use egret_dbt_api::{DbtPlanningMilestone, DbtPlanningMilestoneRef, DbtPlanningMilestoneState};
use egret_metastore::Db;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::planning::errors::{PlanError, StoreError};
use crate::planning::store;
use crate::planning::{rules, tree};

/// Milestones of one workspace.
pub const MAX_MILESTONES: i64 = 200;

/// A new milestone.
#[derive(Debug, Clone)]
pub struct NewMilestone {
    pub title: String,
    pub description: String,
    pub due_date: Option<NaiveDate>,
}

/// A partial milestone update; absent fields stay unchanged, `due_date: Some(None)` clears it.
#[derive(Debug, Clone, Default)]
pub struct MilestonePatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_date: Option<Option<NaiveDate>>,
    pub closed: Option<bool>,
}

fn unique_to_exists(e: sqlx::Error) -> StoreError {
    if let sqlx::Error::Database(db) = &e {
        if db.code().as_deref() == Some("23505") {
            return PlanError::MilestoneExists.into();
        }
    }
    StoreError::Db(e)
}

#[derive(Debug, sqlx::FromRow)]
struct ListRow {
    id: Uuid,
    title: String,
    due_date: Option<NaiveDate>,
    description: String,
    closed: bool,
    open_issues: i32,
    closed_issues: i32,
}

impl ListRow {
    fn into_dto(self) -> DbtPlanningMilestone {
        DbtPlanningMilestone {
            r#ref: DbtPlanningMilestoneRef {
                id: self.id,
                title: self.title,
                due_date: self.due_date,
            },
            description: self.description,
            closed: self.closed,
            open_issues: self.open_issues,
            closed_issues: self.closed_issues,
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
struct CurrentRow {
    title: String,
    description: String,
    due_date: Option<NaiveDate>,
    closed_at: Option<DateTime<Utc>>,
}

const LIST_SELECT: &str = "SELECT m.id, m.title, m.due_date, m.description, \
        (m.closed_at IS NOT NULL) AS closed, \
        count(i.id) FILTER (WHERE i.status <> 'done')::int4 AS open_issues, \
        count(i.id) FILTER (WHERE i.status = 'done')::int4 AS closed_issues \
     FROM dbt.plan_milestones m \
     LEFT JOIN dbt.plan_issues i \
       ON i.milestone_id = m.id AND i.workspace_id = m.workspace_id AND i.deleted_at IS NULL";

/// The milestones of the workspace in the requested state, ordered by due date (without one
/// last), then by title; plus the counts of open and closed milestones (all of them).
pub async fn list(
    db: &Db,
    ws: Uuid,
    state: DbtPlanningMilestoneState,
) -> Result<(Vec<DbtPlanningMilestone>, i32, i32), StoreError> {
    let (want_open, want_closed) = match state {
        DbtPlanningMilestoneState::Open => (true, false),
        DbtPlanningMilestoneState::Closed => (false, true),
        DbtPlanningMilestoneState::All => (true, true),
    };
    let sql = format!(
        "{LIST_SELECT} WHERE m.workspace_id = $1 \
           AND (($2 AND m.closed_at IS NULL) OR ($3 AND m.closed_at IS NOT NULL)) \
         GROUP BY m.id \
         ORDER BY m.due_date ASC NULLS LAST, lower(m.title), m.id"
    );
    let rows: Vec<ListRow> = sqlx::query_as::<_, ListRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(want_open)
        .bind(want_closed)
        .fetch_all(&db.pool)
        .await?;
    let (open, closed): (i32, i32) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE closed_at IS NULL)::int4, \
                count(*) FILTER (WHERE closed_at IS NOT NULL)::int4 \
         FROM dbt.plan_milestones WHERE workspace_id = $1",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await?;
    Ok((
        rows.into_iter().map(ListRow::into_dto).collect(),
        open,
        closed,
    ))
}

/// One milestone with its issue counts, for the answer of a create or an edit.
pub async fn get(db: &Db, ws: Uuid, id: Uuid) -> Result<DbtPlanningMilestone, StoreError> {
    let sql = format!("{LIST_SELECT} WHERE m.workspace_id = $1 AND m.id = $2 GROUP BY m.id");
    let row: Option<ListRow> = sqlx::query_as::<_, ListRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(id)
        .fetch_optional(&db.pool)
        .await?;
    row.map(ListRow::into_dto).ok_or(StoreError::NotFound)
}

/// The same read on a transaction's connection, used for the answer of an edit.
async fn get_in(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
) -> Result<DbtPlanningMilestone, StoreError> {
    let sql = format!("{LIST_SELECT} WHERE m.workspace_id = $1 AND m.id = $2 GROUP BY m.id");
    let row: Option<ListRow> = sqlx::query_as::<_, ListRow>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    row.map(ListRow::into_dto).ok_or(StoreError::NotFound)
}

/// Creates a milestone under the workspace lock: the 200 limit and the title (any case) are
/// checked after waiting.
pub async fn create(
    tx: &mut PgConnection,
    ws: Uuid,
    by: Uuid,
    new: NewMilestone,
) -> Result<DbtPlanningMilestone, StoreError> {
    let title = rules::clean_milestone_title(&new.title)?;
    rules::check_milestone_description(&new.description)?;
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.plan_milestones WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&mut *tx)
            .await?;
    if total >= MAX_MILESTONES {
        return Err(PlanError::LimitReached.into());
    }
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_milestones WHERE workspace_id = $1 AND lower(title) = lower($2)",
    )
    .bind(ws)
    .bind(&title)
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_some() {
        return Err(PlanError::MilestoneExists.into());
    }
    let (id, title, due_date, description): (Uuid, String, Option<NaiveDate>, String) =
        sqlx::query_as(
            "INSERT INTO dbt.plan_milestones \
               (workspace_id, title, description, due_date, created_by) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING id, title, due_date, description",
        )
        .bind(ws)
        .bind(&title)
        .bind(&new.description)
        .bind(new.due_date)
        .bind(by)
        .fetch_one(&mut *tx)
        .await
        .map_err(unique_to_exists)?;
    Ok(DbtPlanningMilestone {
        r#ref: DbtPlanningMilestoneRef {
            id,
            title,
            due_date,
        },
        description,
        closed: false,
        open_issues: 0,
        closed_issues: 0,
    })
}

/// Edits a milestone; returns the field names that changed. `closed_at` is set on closing
/// (kept when already closed) and cleared on reopening.
pub async fn update(
    tx: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    patch: MilestonePatch,
) -> Result<(DbtPlanningMilestone, Vec<&'static str>), StoreError> {
    let new_title = match &patch.title {
        Some(title) => Some(rules::clean_milestone_title(title)?),
        None => None,
    };
    if let Some(description) = &patch.description {
        rules::check_milestone_description(description)?;
    }
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let cur: Option<CurrentRow> = sqlx::query_as(
        "SELECT title, description, due_date, closed_at FROM dbt.plan_milestones \
         WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(CurrentRow {
        title: cur_title,
        description: cur_description,
        due_date: cur_due,
        closed_at: cur_closed_at,
    }) = cur
    else {
        return Err(StoreError::NotFound);
    };

    let mut changed: Vec<&'static str> = Vec::new();
    let title = match new_title {
        Some(title) if title != cur_title => {
            let clash: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM dbt.plan_milestones \
                 WHERE workspace_id = $1 AND lower(title) = lower($2) AND id <> $3",
            )
            .bind(ws)
            .bind(&title)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            if clash.is_some() {
                return Err(PlanError::MilestoneExists.into());
            }
            changed.push("title");
            title
        }
        _ => cur_title,
    };
    let description = match patch.description {
        Some(description) if description != cur_description => {
            changed.push("description");
            description
        }
        _ => cur_description,
    };
    let due_date = match patch.due_date {
        Some(due) if due != cur_due => {
            changed.push("due_date");
            due
        }
        _ => cur_due,
    };
    let closed_at = match patch.closed {
        Some(true) if cur_closed_at.is_none() => {
            changed.push("closed");
            Some(Utc::now())
        }
        Some(false) if cur_closed_at.is_some() => {
            changed.push("closed");
            None
        }
        _ => cur_closed_at,
    };
    if changed.is_empty() {
        let row = get_in(&mut *tx, ws, id).await?;
        return Ok((row, changed));
    }
    sqlx::query(
        "UPDATE dbt.plan_milestones \
         SET title = $3, description = $4, due_date = $5, closed_at = $6, updated_at = now() \
         WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(id)
    .bind(&title)
    .bind(&description)
    .bind(due_date)
    .bind(closed_at)
    .execute(&mut *tx)
    .await
    .map_err(unique_to_exists)?;
    let row = get_in(&mut *tx, ws, id).await?;
    Ok((row, changed))
}

/// Deletes a milestone: its live issues keep their place, lose the milestone and get one
/// `milestone_changed` event each. The issues are locked by number and the milestone last.
pub async fn delete(tx: &mut PgConnection, ws: Uuid, by: Uuid, id: Uuid) -> Result<(), StoreError> {
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let issues: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, number FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND milestone_id = $2 AND deleted_at IS NULL \
         ORDER BY number \
         FOR NO KEY UPDATE",
    )
    .bind(ws)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_milestones WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if found.is_none() {
        return Err(StoreError::NotFound);
    }
    sqlx::query(
        "UPDATE dbt.plan_issues SET milestone_id = NULL, updated_at = now() \
         WHERE workspace_id = $1 AND milestone_id = $2",
    )
    .bind(ws)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    for (issue, _) in &issues {
        store::event(
            &mut *tx,
            ws,
            *issue,
            Some(by),
            "milestone_changed",
            json!({ "from": id, "to": null }),
        )
        .await?;
    }
    sqlx::query("DELETE FROM dbt.plan_milestones WHERE workspace_id = $1 AND id = $2")
        .bind(ws)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
