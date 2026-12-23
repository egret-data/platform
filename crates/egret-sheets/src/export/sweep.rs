//! The export sweeper (spec 2026-12-23-r5-sheets-s4-design.md §6.2): every 5 minutes, files
//! never downloaded within their TTL are deleted and their jobs marked `expired`, and jobs still
//! `queued`/`running` past the job timeout plus [`STALE_GRACE`] are marked `failed`.

use std::time::Duration;

use egret_core::{Error, Result};
use egret_metastore::Db;
use uuid::Uuid;

use super::job::{ExportService, RESTART_MESSAGE};

/// How often [`spawn_sweeper`] runs.
pub const SWEEP_EVERY: Duration = Duration::from_secs(300);

/// Delete the objects of jobs past `expires_at` (by the service clock) and mark the jobs
/// `expired`. Returns how many files went.
pub async fn sweep_expired(db: &Db, svc: &ExportService) -> Result<u64> {
    let expired: Vec<(Uuid, String)> = sqlx::query_as(
        "UPDATE sheets.export_jobs j SET object_key = NULL, state = 'expired' \
           FROM (SELECT id, object_key FROM sheets.export_jobs \
                  WHERE object_key IS NOT NULL AND expires_at <= $1 \
                  ORDER BY expires_at LIMIT 1000 FOR UPDATE SKIP LOCKED) old \
          WHERE j.id = old.id \
      RETURNING j.id, old.object_key",
    )
    .bind(svc.now())
    .fetch_all(&db.pool)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    if let Some(storage) = svc.storage() {
        for (_, key) in &expired {
            if let Err(e) = storage.delete(key).await {
                // The row no longer names it; the bucket lifecycle rule is the backstop.
                tracing::warn!(error = %e, "sheets export: deleting an expired file failed");
            }
        }
    }
    Ok(expired.len() as u64)
}

/// Time past the job timeout before a `queued`/`running` job counts as lost. A live job ends
/// itself within the timeout (engine read, writing and upload included), so only a job whose
/// process stopped is ever this old.
pub const STALE_GRACE: Duration = Duration::from_secs(300);

/// Jobs `queued` or `running` for longer than the job timeout plus [`STALE_GRACE`] (by the
/// service clock) become `failed` with [`RESTART_MESSAGE`]: the process running them stopped
/// (a crash, a restart, the old side of a rolling deploy), so they would otherwise stay
/// `running` forever and count toward the per-user limit. Age, not "created before this process
/// started", decides, so a job still running on another live instance is never cut. A lost job
/// this process still tracks is cancelled too. Returns how many.
pub async fn fail_stale(db: &Db, svc: &ExportService) -> Result<u64> {
    let max_age = chrono::Duration::from_std(svc.timeout + STALE_GRACE)
        .map_err(|e| Error::Internal(e.into()))?;
    let failed: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE sheets.export_jobs SET state = 'failed', error = $1 \
          WHERE state IN ('queued', 'running') AND created_at <= $2 \
      RETURNING id",
    )
    .bind(serde_json::json!({ "code": "export_interrupted", "message": RESTART_MESSAGE }))
    .bind(svc.now() - max_age)
    .fetch_all(&db.pool)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    for id in &failed {
        svc.cancel(*id);
    }
    Ok(failed.len() as u64)
}

/// Run [`sweep_expired`] and [`fail_stale`] at once and then every [`SWEEP_EVERY`] until the
/// process stops.
pub fn spawn_sweeper(db: Db, svc: ExportService) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            match sweep_expired(&db, &svc).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "sheets export: expired files swept"),
                Err(e) => {
                    tracing::warn!(error = %e, "sheets export: sweeping expired files failed")
                }
            }
            match fail_stale(&db, &svc).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(jobs = n, "sheets export: lost jobs failed"),
                Err(e) => tracing::warn!(error = %e, "sheets export: failing lost jobs failed"),
            }
        }
    })
}
