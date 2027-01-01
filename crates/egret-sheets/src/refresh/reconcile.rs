//! The repair loop that keeps `automation.sheet_refreshes` equal to `sheets.refresh_policies`
//! (plan D13, Task 5): runs at start and every 10 minutes, one replica at a time.

use std::time::Duration;

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::policy;
use super::schedule::sync_flow;
use crate::dto::RefreshMode;
use crate::routes_workbook::SheetsApiState;

/// What one pass did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Reconciled {
    pub synced: usize,
    pub removed: usize,
    pub busy: usize,
    pub failed: usize,
}

const PAGE: i64 = 500;
const LOCK_KEY: &str = "sheets.refresh.reconcile";

/// Bring every scheduled policy's row in step with its policy once.
pub async fn reconcile_once(st: &SheetsApiState) -> Result<Reconciled, String> {
    let mut conn = st.db.pool.acquire().await.map_err(|e| e.to_string())?;
    // A session lock: a pass that is dropped must close its connection, not
    // return it to the pool still locked. Set before the lock is asked for,
    // so a drop while waiting for the answer is covered too.
    conn.close_on_drop();
    let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))")
        .bind(LOCK_KEY)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;
    if !got {
        return Ok(Reconciled::default());
    }
    let res = run_pages(st).await;
    let _ = sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock(hashtext($1))")
        .bind(LOCK_KEY)
        .fetch_one(&mut *conn)
        .await;
    drop(conn);
    res
}

async fn run_pages(st: &SheetsApiState) -> Result<Reconciled, String> {
    let mut out = Reconciled::default();
    let mut cursor = Uuid::nil();
    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT workbook_id FROM sheets.refresh_policies \
              WHERE workbook_id > $1 ORDER BY workbook_id LIMIT $2",
        )
        .bind(cursor)
        .bind(PAGE)
        .fetch_all(&st.db.pool)
        .await
        .map_err(|e| e.to_string())?;
        if ids.is_empty() {
            break;
        }
        cursor = *ids.last().expect("non-empty page");
        for wb in &ids {
            let mut tx = st.db.pool.begin().await.map_err(|e| e.to_string())?;
            let row = match policy::load_policy_locked_skip(&mut tx, *wb).await {
                Ok(Some(row)) => row,
                Ok(None) => {
                    tx.rollback().await.ok();
                    out.busy += 1;
                    continue;
                }
                Err(e) => {
                    tx.rollback().await.ok();
                    tracing::warn!(workbook = %wb, error = %format!("{e:?}"), "sheets refresh schedule repair failed");
                    out.failed += 1;
                    continue;
                }
            };
            let info: Option<(Uuid, bool, Uuid)> = sqlx::query_as(
                "SELECT workspace_id, deleted_at IS NOT NULL, created_by \
                   FROM sheets.workbooks WHERE id = $1",
            )
            .bind(wb)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            let Some((workspace, trashed, owner)) = info else {
                tx.rollback().await.ok();
                continue;
            };
            let enabled = row.enabled && !trashed;
            match sync_flow(st, workspace, *wb, &row, enabled, owner).await {
                Ok(()) => {
                    let scheduled = row.mode == RefreshMode::Scheduled && row.schedule.is_some();
                    if scheduled {
                        out.synced += 1;
                    } else {
                        out.removed += 1;
                    }
                }
                Err(e) => {
                    tx.rollback().await.ok();
                    tracing::warn!(workbook = %wb, error = %e, "sheets refresh schedule repair failed");
                    out.failed += 1;
                    continue;
                }
            }
            tx.commit().await.map_err(|e| e.to_string())?;
        }
        if (ids.len() as i64) < PAGE {
            break;
        }
    }
    Ok(out)
}

/// Start the repair loop: once at start, then every `every`, until `cancel`.
pub fn spawn(
    st: SheetsApiState,
    every: Duration,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if cancel.is_cancelled() {
            return;
        }
        run_and_log(&st).await;
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => run_and_log(&st).await,
            }
        }
    })
}

async fn run_and_log(st: &SheetsApiState) {
    match reconcile_once(st).await {
        Ok(r) if r.synced + r.removed + r.failed > 0 => tracing::info!(
            synced = r.synced,
            removed = r.removed,
            busy = r.busy,
            failed = r.failed,
            "sheets refresh schedules repaired"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "sheets refresh schedule repair pass failed"),
    }
}
