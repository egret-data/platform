//! Keeps the co-editing log to a day, 50,000 entries a workbook, and each `inverse` to ten
//! minutes. Each workbook is swept under an advisory lock, so two replicas never do one twice.

use std::time::Duration;

use egret_core::{Error, Result};
use egret_metastore::Db;
use uuid::Uuid;

/// Entries kept of one workbook.
const KEPT: i64 = 50_000;
const EVERY: Duration = Duration::from_secs(60);

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// Sweeps every workbook whose log is due.
pub async fn sweep(db: &Db) -> Result<()> {
    let due: Vec<Uuid> = sqlx::query_scalar(
        "SELECT workbook_id FROM sheets.workbook_ops \
          WHERE created_at < now() - interval '24 hours' \
             OR (inverse IS NOT NULL AND created_at < now() - interval '10 minutes') \
          UNION \
         SELECT workbook_id FROM sheets.workbook_ops \
          GROUP BY workbook_id HAVING count(*) > $1 \
          ORDER BY workbook_id",
    )
    .bind(KEPT)
    .fetch_all(&db.pool)
    .await
    .map_err(db_err)?;
    for wb in due {
        if let Err(error) = sweep_one(db, wb).await {
            tracing::warn!(workbook = %wb, %error, "sweeping one workbook's co-editing log failed");
        }
    }
    Ok(())
}

async fn sweep_one(db: &Db, wb: Uuid) -> Result<()> {
    let mut tx = db.pool.begin().await.map_err(db_err)?;
    let mine: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtext('sheets.ops:' || $1::uuid::text))",
    )
    .bind(wb)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if !mine {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM sheets.workbook_ops \
          WHERE workbook_id = $1 \
            AND (created_at < now() - interval '24 hours' \
                 OR seq < (SELECT seq FROM sheets.workbook_ops WHERE workbook_id = $1 \
                            ORDER BY seq DESC OFFSET $2 LIMIT 1))",
    )
    .bind(wb)
    .bind(KEPT - 1)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query(
        "UPDATE sheets.workbook_ops SET inverse = NULL \
          WHERE workbook_id = $1 AND inverse IS NOT NULL \
            AND created_at < now() - interval '10 minutes'",
    )
    .bind(wb)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)
}

/// [`sweep`] once a minute, for as long as the server runs.
pub fn spawn_sweeper(db: Db) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(EVERY);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            if let Err(error) = sweep(&db).await {
                tracing::warn!(%error, "sweeping the sheets co-editing log failed");
            }
        }
    })
}
