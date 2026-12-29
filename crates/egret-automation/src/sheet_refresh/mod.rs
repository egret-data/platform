//! Scheduled workbook refreshes without the workflow engine (Airflow A1).
//!
//! `SheetRefreshScheduler` implements the existing [`SheetRefreshFlowPort`] seam over
//! `automation.sheet_refreshes`; `egret-sheets` keeps that table equal to its refresh policies
//! and implements [`SheetRefreshPort`](egret_analytics_api::SheetRefreshPort) for the runs.

pub mod next_fire;
pub mod runner;
pub mod store;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use egret_analytics_api::{RefreshFlowSpec, SheetRefreshFlowPort};
use egret_metastore::Db;
use uuid::Uuid;

/// The port `egret-sheets` calls to keep one row per workbook schedule.
#[derive(Clone)]
pub struct SheetRefreshScheduler {
    db: Db,
}

impl SheetRefreshScheduler {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

async fn sync_row(db: &Db, spec: &RefreshFlowSpec) -> Result<(), String> {
    let mut tx = db.pool.begin().await.map_err(|e| e.to_string())?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    let next_run_at = if spec.enabled {
        Some(next_fire::next_fire(&spec.cron, &spec.timezone, now).map_err(|e| e.to_string())?)
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO automation.sheet_refreshes \
            (workbook_id, workspace_id, cron, timezone, enabled, next_run_at, updated_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (workbook_id) DO UPDATE \
            SET workspace_id = EXCLUDED.workspace_id, cron = EXCLUDED.cron, \
                timezone = EXCLUDED.timezone, enabled = EXCLUDED.enabled, \
                next_run_at = EXCLUDED.next_run_at, \
                generation = automation.sheet_refreshes.generation + 1, \
                attempt = 1, retry_at = NULL, updated_by = EXCLUDED.updated_by, \
                updated_at = now() \
          WHERE (automation.sheet_refreshes.cron, automation.sheet_refreshes.timezone, \
                 automation.sheet_refreshes.enabled, automation.sheet_refreshes.workspace_id) \
                IS DISTINCT FROM (EXCLUDED.cron, EXCLUDED.timezone, EXCLUDED.enabled, \
                                  EXCLUDED.workspace_id)",
    )
    .bind(spec.workbook)
    .bind(spec.workspace)
    .bind(&spec.cron)
    .bind(&spec.timezone)
    .bind(spec.enabled)
    .bind(next_run_at)
    .bind(spec.by)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

#[async_trait]
impl SheetRefreshFlowPort for SheetRefreshScheduler {
    async fn sync(&self, spec: RefreshFlowSpec) -> Result<(), String> {
        sync_row(&self.db, &spec).await
    }

    async fn remove(&self, workspace: Uuid, workbook: Uuid) -> Result<(), String> {
        sqlx::query(
            "DELETE FROM automation.sheet_refreshes \
              WHERE workbook_id = $1 AND workspace_id = $2",
        )
        .bind(workbook)
        .bind(workspace)
        .execute(&self.db.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn next_run(
        &self,
        workspace: Uuid,
        workbook: Uuid,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let next: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
            "SELECT next_run_at FROM automation.sheet_refreshes \
              WHERE workbook_id = $1 AND workspace_id = $2",
        )
        .bind(workbook)
        .bind(workspace)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(next.flatten())
    }

    async fn pending_retry(&self, workspace: Uuid, workbook: Uuid) -> Result<bool, String> {
        store::retry_pending(&self.db, workspace, workbook)
            .await
            .map_err(|e| e.to_string())
    }
}
