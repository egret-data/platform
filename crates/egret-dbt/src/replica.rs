//! Which egret process owns which session and command.
//!
//! A process registers a random id and refreshes its heartbeat; rows it creates carry it as
//! `owner`. Another process may reclaim a row only when the owner's heartbeat is older than
//! 30 s (or the owner never registered: rows from before the column existed). That is
//! the whole mechanism: no leader election, no per-row lease, one small table. The cost is that
//! after a crash the rows wait up to the lease before the sweep takes them over.

use std::time::Duration;

use egret_core::{Error, Result};
use egret_metastore::Db;
use uuid::Uuid;

pub const BEAT_EVERY: Duration = Duration::from_secs(10);

/// SQL predicate (a literal, so it concatenates into a query): the row's `owner` is not a live
/// replica. `$1` is this process, `$2` is `include_own`, which also matches rows owned by this
/// very process (startup, where any row it "owns" is from a restart that reused the id). Without
/// it a process never claims its own rows, registered or not. The lease is 30 s.
macro_rules! dead_owner {
    () => {
        "(($2 AND owner = $1) OR (owner IS DISTINCT FROM $1 AND NOT EXISTS ( \
            SELECT 1 FROM dbt.replicas r WHERE r.id = owner \
              AND r.heartbeat_at > now() - interval '30 seconds')))"
    };
}
pub(crate) use dead_owner;

#[derive(Clone)]
pub struct Replica {
    db: Db,
    id: Uuid,
    /// Set by `deregister`: the heartbeat loop must not bring the row back while the process
    /// finishes shutting down.
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

impl Replica {
    /// Register this process. Must happen before it claims any row.
    pub async fn register(db: Db, id: Uuid) -> Result<Self> {
        let me = Self {
            db,
            id,
            stopped: Default::default(),
        };
        me.beat().await?;
        Ok(me)
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Refresh the heartbeat (and re-register if the row was purged) and forget replicas that
    /// have been dead for a long time.
    pub async fn beat(&self) -> Result<()> {
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO dbt.replicas (id) VALUES ($1) \
             ON CONFLICT (id) DO UPDATE SET heartbeat_at = now()",
        )
        .bind(self.id)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        sqlx::query("DELETE FROM dbt.replicas WHERE heartbeat_at < now() - interval '1 hour'")
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// Stop claiming to be alive: this process's rows become reclaimable at once. For a clean
    /// shutdown; a crash waits for the lease instead.
    pub async fn deregister(&self) -> Result<()> {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        sqlx::query("DELETE FROM dbt.replicas WHERE id = $1")
            .bind(self.id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}
