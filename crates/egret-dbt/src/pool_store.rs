//! Concurrency pools (#1132) and the reason a run waits (#1139).
//!
//! A pool belongs to a workspace and has slots for each environment type. A run takes a slot
//! when it starts and holds it while it is `running` with `job_runs.pool_id` set, so every way a
//! run ends frees the slot without a second write. A run that finds the pool full stays `queued`
//! (or, for a run an execution already drives, waits in its first step) with a `run_waits` row.
//!
//! Slots are given under `SELECT ... FOR UPDATE` of the pool row: two runs racing for the last
//! slot are serialised, one of them waits. The place in the queue is never stored: it is
//! `row_number()` over `(since, run_id)` when read, so it cannot go stale.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::{
    DbtCreatePoolRequest, DbtDeploymentType, DbtPoolDetail, DbtPoolDto, DbtPoolPipelineRef,
    DbtPoolQueueItem, DbtPoolSlots, DbtRunWaiting, DbtUpdatePoolRequest, DbtWaitKind,
};
use egret_metastore::Db;
use sqlx::{FromRow, Postgres, Transaction};
use std::collections::HashMap;
use uuid::Uuid;

pub const MAX_SLOTS: i32 = 256;

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

fn deployment(s: &str) -> DbtDeploymentType {
    if s == "production" {
        DbtDeploymentType::Production
    } else {
        DbtDeploymentType::Staging
    }
}

/// What a pool answered a run that asked for a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The run holds a slot now (`pool_id` is set), or its pipeline names no pool.
    Granted,
    /// The pool is full or others are ahead: the run waits (a `run_waits` row says so).
    Wait,
}

/// Why a pool call was refused.
#[derive(Debug)]
pub enum PoolRefusal {
    Exists,
    NotFound,
    SlotsInvalid,
    NameInvalid,
    /// The pipelines of the pinned releases that still name the pool.
    InUse(Vec<DbtPoolPipelineRef>),
}

pub type PoolResult<T> = std::result::Result<T, PoolRefusal>;

#[derive(Clone)]
pub struct PoolRepo {
    db: Db,
}

#[derive(FromRow)]
struct PoolRow {
    id: Uuid,
    name: String,
    description: Option<String>,
    slots_production: i32,
    slots_staging: i32,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct ItemRow {
    run_id: Uuid,
    project_id: Uuid,
    pipeline: String,
    deployment_type: String,
    position: i64,
    since: DateTime<Utc>,
}

pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 41
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn slots_ok(s: &DbtPoolSlots) -> bool {
    (1..=MAX_SLOTS).contains(&s.production) && (1..=MAX_SLOTS).contains(&s.staging)
}

impl PoolRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    async fn dto(&self, r: PoolRow, ws: Uuid) -> Result<DbtPoolDto> {
        let used: Vec<(String, i64)> = sqlx::query_as(
            "SELECT e.deployment_type, count(*) FROM dbt.job_runs r \
               JOIN dbt.environments e ON e.id = r.environment_id \
              WHERE r.pool_id = $1 AND r.status = 'running' GROUP BY 1",
        )
        .bind(r.id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let waiting: Vec<(String, i64)> = sqlx::query_as(
            "SELECT w.deployment_type, count(*) FROM dbt.run_waits w \
               JOIN dbt.job_runs r ON r.id = w.run_id \
              WHERE w.pool_id = $1 AND r.pool_id IS NULL AND r.status IN ('queued','running') \
              GROUP BY 1",
        )
        .bind(r.id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let by = |v: &[(String, i64)]| {
            let n = |t: &str| {
                v.iter()
                    .find(|(k, _)| k == t)
                    .map(|(_, n)| *n as i32)
                    .unwrap_or(0)
            };
            DbtPoolSlots {
                production: n("production"),
                staging: n("staging"),
            }
        };
        Ok(DbtPoolDto {
            pipelines: self.pipelines_of(ws, &r.name).await?,
            name: r.name,
            description: r.description,
            slots: DbtPoolSlots {
                production: r.slots_production,
                staging: r.slots_staging,
            },
            used: by(&used),
            waiting: by(&waiting),
            updated_at: r.updated_at,
        })
    }

    /// The pipelines of the releases the environments pin that name the pool.
    async fn pipelines_of(&self, ws: Uuid, pool: &str) -> Result<Vec<DbtPoolPipelineRef>> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT DISTINCT rp.project_id, rp.name FROM dbt.environments e \
               JOIN dbt.projects p ON p.id = e.project_id \
               JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id \
                AND rp.project_id = e.project_id \
              WHERE p.workspace_id = $1 AND rp.spec ->> 'pool' = $2 \
              ORDER BY 1, 2",
        )
        .bind(ws)
        .bind(pool)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(project_id, name)| DbtPoolPipelineRef { project_id, name })
            .collect())
    }

    pub async fn list(&self, ws: Uuid) -> Result<Vec<DbtPoolDto>> {
        let rows: Vec<PoolRow> = sqlx::query_as(
            "SELECT id, name, description, slots_production, slots_staging, updated_at \
               FROM dbt.pools WHERE workspace_id = $1 ORDER BY name",
        )
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(self.dto(r, ws).await?);
        }
        Ok(out)
    }

    async fn row(&self, ws: Uuid, name: &str) -> Result<Option<PoolRow>> {
        sqlx::query_as(
            "SELECT id, name, description, slots_production, slots_staging, updated_at \
               FROM dbt.pools WHERE workspace_id = $1 AND name = $2",
        )
        .bind(ws)
        .bind(name)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn get(&self, ws: Uuid, name: &str) -> Result<Option<DbtPoolDto>> {
        match self.row(ws, name).await? {
            Some(r) => Ok(Some(self.dto(r, ws).await?)),
            None => Ok(None),
        }
    }

    /// The pool with who holds its slots (`position` is the order they took them) and who waits
    /// (`position` is the place in the queue of its environment type).
    pub async fn detail(
        &self,
        ws: Uuid,
        name: &str,
        with_runs: bool,
    ) -> Result<Option<DbtPoolDetail>> {
        let Some(r) = self.row(ws, name).await? else {
            return Ok(None);
        };
        let id = r.id;
        // The counts are on the pool; who holds a slot and who waits is run data, so it is read
        // (and sent) only to a caller that may read runs.
        if !with_runs {
            return Ok(Some(DbtPoolDetail {
                pool: self.dto(r, ws).await?,
                holders: None,
                queue: None,
            }));
        }
        let holders: Vec<ItemRow> = sqlx::query_as(
            "SELECT r.id AS run_id, r.project_id, COALESCE(r.pipeline_name, '') AS pipeline, \
                    e.deployment_type, \
                    row_number() OVER (PARTITION BY e.deployment_type \
                                       ORDER BY r.started_at, r.id) AS position, \
                    COALESCE(r.started_at, r.queued_at) AS since \
               FROM dbt.job_runs r JOIN dbt.environments e ON e.id = r.environment_id \
              WHERE r.pool_id = $1 AND r.status = 'running' \
              ORDER BY e.deployment_type, position",
        )
        .bind(id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let queue: Vec<ItemRow> = sqlx::query_as(
            "SELECT q.run_id, r.project_id, COALESCE(r.pipeline_name, '') AS pipeline, \
                    q.deployment_type, q.position, q.since \
               FROM (SELECT w.run_id, w.deployment_type, w.since, \
                            row_number() OVER (PARTITION BY w.deployment_type \
                                               ORDER BY w.since, w.run_id) AS position \
                       FROM dbt.run_waits w JOIN dbt.job_runs rr ON rr.id = w.run_id \
                      WHERE w.pool_id = $1 AND rr.pool_id IS NULL \
                        AND rr.status IN ('queued','running')) q \
               JOIN dbt.job_runs r ON r.id = q.run_id \
              ORDER BY q.deployment_type, q.position",
        )
        .bind(id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let item = |i: ItemRow| DbtPoolQueueItem {
            run_id: i.run_id,
            project_id: i.project_id,
            pipeline: i.pipeline,
            deployment_type: deployment(&i.deployment_type),
            position: i.position as i32,
            since: i.since,
        };
        Ok(Some(DbtPoolDetail {
            pool: self.dto(r, ws).await?,
            holders: Some(holders.into_iter().map(item).collect()),
            queue: Some(queue.into_iter().map(item).collect()),
        }))
    }

    pub async fn create(
        &self,
        ws: Uuid,
        by: Uuid,
        req: &DbtCreatePoolRequest,
    ) -> Result<PoolResult<DbtPoolDto>> {
        if !valid_name(&req.name) {
            return Ok(Err(PoolRefusal::NameInvalid));
        }
        if !slots_ok(&req.slots) {
            return Ok(Err(PoolRefusal::SlotsInvalid));
        }
        let description = req.description.as_deref().filter(|d| !d.is_empty());
        let made = sqlx::query(
            "INSERT INTO dbt.pools (workspace_id, name, description, slots_production, \
                                    slots_staging, created_by) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(ws)
        .bind(&req.name)
        .bind(description)
        .bind(req.slots.production)
        .bind(req.slots.staging)
        .bind(by)
        .execute(&self.db.pool)
        .await;
        match made {
            Ok(_) => {}
            Err(sqlx::Error::Database(d)) if d.is_unique_violation() => {
                return Ok(Err(PoolRefusal::Exists))
            }
            Err(e) => return Err(internal(e)),
        }
        match self.get(ws, &req.name).await? {
            Some(p) => Ok(Ok(p)),
            None => Ok(Err(PoolRefusal::NotFound)),
        }
    }

    /// Returns the pool before and after, so the audit can say what changed.
    pub async fn update(
        &self,
        ws: Uuid,
        name: &str,
        req: &DbtUpdatePoolRequest,
    ) -> Result<PoolResult<(DbtPoolDto, DbtPoolDto)>> {
        if req.slots.as_ref().is_some_and(|s| !slots_ok(s)) {
            return Ok(Err(PoolRefusal::SlotsInvalid));
        }
        // The pool row is the lock a start takes, so the change and a start do not interleave.
        // Taking it first also pins `before`: a second change waits here, so the audited
        // `slots_before` is what this change really replaced.
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let locked: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.pools WHERE workspace_id = $1 AND name = $2 FOR UPDATE",
        )
        .bind(ws)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        if locked.is_none() {
            return Ok(Err(PoolRefusal::NotFound));
        }
        let Some(before) = self.get(ws, name).await? else {
            return Ok(Err(PoolRefusal::NotFound));
        };
        let n = sqlx::query(
            "UPDATE dbt.pools SET \
               description = CASE WHEN $3 THEN $4 ELSE description END, \
               slots_production = COALESCE($5, slots_production), \
               slots_staging = COALESCE($6, slots_staging), updated_at = now() \
             WHERE workspace_id = $1 AND name = $2",
        )
        .bind(ws)
        .bind(name)
        .bind(req.description.is_some())
        .bind(req.description.as_deref().filter(|d| !d.is_empty()))
        .bind(req.slots.as_ref().map(|s| s.production))
        .bind(req.slots.as_ref().map(|s| s.staging))
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        tx.commit().await.map_err(internal)?;
        if n == 0 {
            return Ok(Err(PoolRefusal::NotFound));
        }
        match self.get(ws, name).await? {
            Some(after) => Ok(Ok((before, after))),
            None => Ok(Err(PoolRefusal::NotFound)),
        }
    }

    pub async fn delete(&self, ws: Uuid, name: &str) -> Result<PoolResult<()>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.pools WHERE workspace_id = $1 AND name = $2 FOR UPDATE",
        )
        .bind(ws)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some(id) = id else {
            return Ok(Err(PoolRefusal::NotFound));
        };
        let users = self.pipelines_of(ws, name).await?;
        if !users.is_empty() {
            return Ok(Err(PoolRefusal::InUse(users)));
        }
        sqlx::query("DELETE FROM dbt.pools WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Ok(()))
    }

    /// Ask for the slot of the pool the run's pipeline names. A run whose pipeline names no
    /// pool, or a pool the workspace does not have, is not held back (`Granted`). The call is
    /// idempotent: a run that already holds its slot is `Granted` again.
    pub async fn acquire(&self, run: Uuid) -> Result<Admission> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let a = acquire_in(&mut tx, run).await?;
        tx.commit().await.map_err(internal)?;
        Ok(a)
    }

    /// Drop the wait of a run that ends without a slot (cancelled, swept).
    pub async fn forget(&self, run: Uuid) -> Result<()> {
        sqlx::query("DELETE FROM dbt.run_waits WHERE run_id = $1")
            .bind(run)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// The reason each of these runs waits, with its place in the queue (pool waits).
    pub async fn waits(&self, runs: &[Uuid]) -> Result<HashMap<Uuid, DbtRunWaiting>> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        #[derive(FromRow)]
        struct W {
            run_id: Uuid,
            kind: String,
            pool_name: Option<String>,
            asset_key: Option<String>,
            asset_partition: Option<String>,
            position: Option<i64>,
            since: DateTime<Utc>,
        }
        // The position is counted over the whole queue of the pool, not just these runs.
        let rows: Vec<W> = sqlx::query_as(
            "SELECT w.run_id, w.kind, pl.name AS pool_name, w.asset_key, w.asset_partition, \
                    q.position, w.since \
               FROM dbt.run_waits w \
               LEFT JOIN dbt.pools pl ON pl.id = w.pool_id \
               LEFT JOIN (SELECT x.run_id, \
                                 row_number() OVER (PARTITION BY x.pool_id, x.deployment_type \
                                                    ORDER BY x.since, x.run_id) AS position \
                            FROM dbt.run_waits x JOIN dbt.job_runs xr ON xr.id = x.run_id \
                           WHERE x.kind = 'pool' AND xr.pool_id IS NULL \
                             AND xr.status IN ('queued','running')) q ON q.run_id = w.run_id \
              WHERE w.run_id = ANY($1)",
        )
        .bind(runs)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|w| {
                let pool = w.kind == "pool";
                (
                    w.run_id,
                    DbtRunWaiting {
                        kind: if pool {
                            DbtWaitKind::Pool
                        } else {
                            DbtWaitKind::Asset
                        },
                        name: if pool { w.pool_name } else { w.asset_key }.unwrap_or_default(),
                        position: if pool {
                            w.position.map(|p| p as i32)
                        } else {
                            None
                        },
                        partition: if pool { None } else { w.asset_partition },
                        since: w.since,
                    },
                )
            })
            .collect())
    }
}

/// [`PoolRepo::acquire`] inside the caller's transaction: the job runner claims a run with it, so
/// the slot and the `running` status are given or refused together.
pub async fn acquire_in(tx: &mut Transaction<'_, Postgres>, run: Uuid) -> Result<Admission> {
    #[derive(FromRow)]
    struct RunInfo {
        status: String,
        pool_id: Option<Uuid>,
        workspace_id: Uuid,
        deployment_type: String,
        pool: Option<String>,
    }
    let r: Option<RunInfo> = sqlx::query_as(
        "SELECT r.status::text AS status, r.pool_id, p.workspace_id, e.deployment_type, \
                rp.spec ->> 'pool' AS pool \
           FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
           JOIN dbt.environments e ON e.id = r.environment_id \
           LEFT JOIN dbt.release_pipelines rp ON rp.release_id = r.release_id \
            AND rp.project_id = r.project_id AND rp.name = r.pipeline_name \
          WHERE r.id = $1",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    let Some(r) = r else {
        return Ok(Admission::Granted);
    };
    if r.pool_id.is_some() || !matches!(r.status.as_str(), "queued" | "running") {
        return Ok(Admission::Granted);
    }
    let Some(name) = r.pool else {
        return Ok(Admission::Granted);
    };
    // The pool row is the lock: whoever holds it counts the slots and gives one.
    let pool: Option<(Uuid, i32, i32)> = sqlx::query_as(
        "SELECT id, slots_production, slots_staging FROM dbt.pools \
          WHERE workspace_id = $1 AND name = $2 FOR UPDATE",
    )
    .bind(r.workspace_id)
    .bind(&name)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    let Some((pool_id, prod, stag)) = pool else {
        return Ok(Admission::Granted);
    };
    let slots = if r.deployment_type == "production" {
        prod
    } else {
        stag
    };
    let used: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs h JOIN dbt.environments he ON he.id = h.environment_id \
          WHERE h.pool_id = $1 AND h.status = 'running' AND he.deployment_type = $2",
    )
    .bind(pool_id)
    .bind(&r.deployment_type)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    sqlx::query(
        "INSERT INTO dbt.run_waits (run_id, kind, pool_id, deployment_type) \
         VALUES ($1, 'pool', $2, $3) ON CONFLICT (run_id) DO NOTHING",
    )
    .bind(run)
    .bind(pool_id)
    .bind(&r.deployment_type)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    // Those ahead in the queue take the free slots first.
    let ahead: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.run_waits w JOIN dbt.job_runs wr ON wr.id = w.run_id, \
                (SELECT since FROM dbt.run_waits WHERE run_id = $3) me \
          WHERE w.pool_id = $1 AND w.deployment_type = $2 AND wr.pool_id IS NULL \
            AND wr.status IN ('queued','running') AND w.run_id <> $3 \
            AND (w.since, w.run_id) < (me.since, $3)",
    )
    .bind(pool_id)
    .bind(&r.deployment_type)
    .bind(run)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    if ahead >= (slots as i64 - used).max(0) {
        return Ok(Admission::Wait);
    }
    sqlx::query("UPDATE dbt.job_runs SET pool_id = $2 WHERE id = $1")
        .bind(run)
        .bind(pool_id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    sqlx::query("DELETE FROM dbt.run_waits WHERE run_id = $1")
        .bind(run)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    Ok(Admission::Granted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_documented_pattern() {
        assert!(valid_name("lake_write"));
        assert!(valid_name("a"));
        assert!(!valid_name(""));
        assert!(!valid_name("Lake"));
        assert!(!valid_name("1pool"));
        assert!(!valid_name("has-dash"));
        assert!(valid_name(&format!("a{}", "b".repeat(40))));
        assert!(!valid_name(&format!("a{}", "b".repeat(41))));
    }

    #[test]
    fn slots_are_one_to_the_cap_for_each_type() {
        let s = |p, g| DbtPoolSlots {
            production: p,
            staging: g,
        };
        assert!(slots_ok(&s(1, 1)));
        assert!(slots_ok(&s(MAX_SLOTS, MAX_SLOTS)));
        assert!(!slots_ok(&s(0, 1)));
        assert!(!slots_ok(&s(1, MAX_SLOTS + 1)));
    }
}
