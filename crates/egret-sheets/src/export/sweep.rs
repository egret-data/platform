//! The export sweeper (spec 2026-12-23-r5-sheets-s4-design.md §6.2): every 5 minutes, files
//! never downloaded within their TTL are deleted and their jobs marked `expired`.

use std::time::Duration;

use egret_core::{Error, Result};
use egret_metastore::Db;
use uuid::Uuid;

use super::job::ExportService;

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

/// Run [`sweep_expired`] every [`SWEEP_EVERY`] until the process stops.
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
        }
    })
}
