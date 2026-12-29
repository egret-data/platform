//! Claims and state writes for `automation.sheet_refreshes` (plan Task 2).
//!
//! Time comes from the database (`now()`) so replicas with different clocks agree. A claim is
//! one `UPDATE … WHERE workbook_id IN (SELECT … FOR UPDATE SKIP LOCKED LIMIT n) RETURNING …`;
//! every later write is matched by workbook **and** claim token, so a lost lease writes nothing.

use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_metastore::Db;
use uuid::Uuid;

use crate::error::AutomationError;
use crate::sheet_refresh::next_fire;

/// One claimed workbook refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub workspace: Uuid,
    pub workbook: Uuid,
    pub token: Uuid,
    pub generation: i64,
    /// `next_run_at` when claimed; unchanged across a retry.
    pub fired_at: DateTime<Utc>,
    /// `COALESCE(retry_at, next_run_at)`.
    pub due_at: DateTime<Utc>,
    /// The database's `now()` at claim time.
    pub now: DateTime<Utc>,
    pub attempt: u8,
    pub reclaims: u8,
}

/// What becomes of the row after a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// Move to the next time from `now()`, dropping times that passed.
    Next,
    /// Retry once after the delay, keeping `fired_at`.
    RetryAfter(Duration),
    /// Pause the schedule (`enabled = false`, no next time).
    Stop,
}

/// Take up to `limit` due rows, each with a fresh token and a lease.
pub async fn claim_due(
    db: &Db,
    limit: i64,
    lease: Duration,
) -> Result<Vec<Claim>, AutomationError> {
    type ClaimRow = (
        Uuid,
        Uuid,
        Uuid,
        i64,
        DateTime<Utc>,
        DateTime<Utc>,
        DateTime<Utc>,
        i16,
        i16,
    );
    let rows: Vec<ClaimRow> = sqlx::query_as(
        "UPDATE automation.sheet_refreshes \
            SET claim_token = gen_random_uuid(), \
                lease_until = now() + make_interval(secs => $2), \
                reclaims = CASE WHEN lease_until IS NOT NULL AND lease_until <= now() \
                                THEN reclaims + 1 ELSE 0 END \
          WHERE workbook_id IN ( \
            SELECT sr.workbook_id FROM automation.sheet_refreshes sr \
              JOIN workspaces w ON w.id = sr.workspace_id AND w.status = 'active' \
             WHERE sr.enabled \
               AND (sr.claim_token IS NULL OR sr.lease_until <= now()) \
               AND COALESCE(sr.retry_at, sr.next_run_at) <= now() \
             ORDER BY COALESCE(sr.retry_at, sr.next_run_at) \
             FOR UPDATE OF sr SKIP LOCKED \
             LIMIT $1 \
          ) \
         RETURNING workspace_id, workbook_id, claim_token, generation, next_run_at, \
                   COALESCE(retry_at, next_run_at), now(), attempt, reclaims",
    )
    .bind(limit)
    .bind(lease.as_secs_f64())
    .fetch_all(&db.pool)
    .await
    .map_err(AutomationError::from_db)?;
    Ok(rows
        .into_iter()
        .map(
            |(workspace, workbook, token, generation, fired_at, due_at, now, attempt, reclaims)| {
                Claim {
                    workspace,
                    workbook,
                    token,
                    generation,
                    fired_at,
                    due_at,
                    now,
                    attempt: attempt as u8,
                    reclaims: reclaims as u8,
                }
            },
        )
        .collect())
}

/// Extend the lease. `false` means the claim was lost (token replaced or lease expired).
pub async fn renew(db: &Db, c: &Claim, lease: Duration) -> Result<bool, AutomationError> {
    let n = sqlx::query(
        "UPDATE automation.sheet_refreshes \
            SET lease_until = now() + make_interval(secs => $3) \
          WHERE workbook_id = $1 AND claim_token = $2 AND lease_until > now()",
    )
    .bind(c.workbook)
    .bind(c.token)
    .bind(lease.as_secs_f64())
    .execute(&db.pool)
    .await
    .map_err(AutomationError::from_db)?
    .rows_affected();
    Ok(n == 1)
}

/// Write the outcome of a run. `false` means the claim was lost and nothing was written.
///
/// `RetryAfter` and `Stop` count only when the schedule's `generation` is unchanged; an edit
/// made during the run makes them behave as `Next`.
pub async fn finish(db: &Db, c: &Claim, how: Finish) -> Result<bool, AutomationError> {
    let mut tx = db.pool.begin().await.map_err(AutomationError::from_db)?;
    let row: Option<(bool, String, String, i64)> = sqlx::query_as(
        "SELECT enabled, cron, timezone, generation \
           FROM automation.sheet_refreshes \
          WHERE workbook_id = $1 AND claim_token = $2 AND workspace_id = $3 \
            AND lease_until > now() \
          FOR UPDATE",
    )
    .bind(c.workbook)
    .bind(c.token)
    .bind(c.workspace)
    .fetch_optional(&mut *tx)
    .await
    .map_err(AutomationError::from_db)?;
    let Some((enabled, cron, timezone, generation)) = row else {
        tx.rollback().await.ok();
        return Ok(false);
    };

    let how = match how {
        Finish::Next => Finish::Next,
        Finish::RetryAfter(_) | Finish::Stop if generation != c.generation => Finish::Next,
        other => other,
    };

    match how {
        Finish::Next => {
            let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
                .fetch_one(&mut *tx)
                .await
                .map_err(AutomationError::from_db)?;
            let next = if enabled {
                Some(
                    next_fire::next_fire(&cron, &timezone, now)
                        .map_err(|e| AutomationError::Internal(e.to_string()))?,
                )
            } else {
                None
            };
            sqlx::query(
                "UPDATE automation.sheet_refreshes \
                    SET next_run_at = $2, attempt = 1, retry_at = NULL, claim_token = NULL, \
                        lease_until = NULL, reclaims = 0, updated_at = now() \
                  WHERE workbook_id = $1 AND claim_token = $3",
            )
            .bind(c.workbook)
            .bind(next)
            .bind(c.token)
            .execute(&mut *tx)
            .await
            .map_err(AutomationError::from_db)?;
        }
        Finish::RetryAfter(d) => {
            sqlx::query(
                "UPDATE automation.sheet_refreshes \
                    SET attempt = 2, retry_at = now() + make_interval(secs => $2), \
                        claim_token = NULL, lease_until = NULL, reclaims = 0, updated_at = now() \
                  WHERE workbook_id = $1 AND claim_token = $3",
            )
            .bind(c.workbook)
            .bind(d.as_secs_f64())
            .bind(c.token)
            .execute(&mut *tx)
            .await
            .map_err(AutomationError::from_db)?;
        }
        Finish::Stop => {
            sqlx::query(
                "UPDATE automation.sheet_refreshes \
                    SET enabled = false, next_run_at = NULL, retry_at = NULL, attempt = 1, \
                        claim_token = NULL, lease_until = NULL, reclaims = 0, updated_at = now() \
                  WHERE workbook_id = $1 AND claim_token = $2",
            )
            .bind(c.workbook)
            .bind(c.token)
            .execute(&mut *tx)
            .await
            .map_err(AutomationError::from_db)?;
        }
    }

    tx.commit().await.map_err(AutomationError::from_db)?;
    Ok(true)
}

/// Drop the claim without changing the schedule (shutdown). `false` means the claim was lost.
pub async fn release(db: &Db, c: &Claim) -> Result<bool, AutomationError> {
    let n = sqlx::query(
        "UPDATE automation.sheet_refreshes \
            SET claim_token = NULL, lease_until = NULL, reclaims = 0, \
                retry_at = CASE WHEN enabled THEN now() ELSE NULL END, updated_at = now() \
          WHERE workbook_id = $1 AND claim_token = $2 AND workspace_id = $3",
    )
    .bind(c.workbook)
    .bind(c.token)
    .bind(c.workspace)
    .execute(&db.pool)
    .await
    .map_err(AutomationError::from_db)?
    .rows_affected();
    Ok(n == 1)
}

/// Whether a first failure is waiting for its retry (`attempt = 2` with `retry_at` set).
pub async fn retry_pending(
    db: &Db,
    workspace: Uuid,
    workbook: Uuid,
) -> Result<bool, AutomationError> {
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM automation.sheet_refreshes \
          WHERE workbook_id = $1 AND workspace_id = $2 AND attempt = 2 AND retry_at IS NOT NULL)",
    )
    .bind(workbook)
    .bind(workspace)
    .fetch_one(&db.pool)
    .await
    .map_err(AutomationError::from_db)?;
    Ok(pending)
}
