//! Backfills (P4.4): what is stored once a plan is confirmed, and what moves it along.
//!
//! A backfill row says what was asked and who decided; its partitions say what the plan decided
//! for each day. A partition that is `queued` gets a pipeline run when the backfill has a free
//! slot (`max_parallel`), and from then on the run's own row says how it went: nothing is copied
//! back, so a backfill never disagrees with its runs.

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::http::ApiError;
use egret_dbt_api::*;
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::pipeline_run::{PipelineRunRepo, Refused, RunBy};
use crate::pipeline_store::PipelineRepo;

/// What a failed `INSERT INTO dbt.backfills` means. The project row is locked and the token is
/// looked up first, so a replay normally never gets here; if one does (another writer, a lock
/// taken elsewhere), the unique index on `plan_token_id` still says it is a used token, not a 500.
pub fn insert_error(e: sqlx::Error) -> ApiError<DbtHttpError> {
    match &e {
        sqlx::Error::Database(d)
            if d.is_unique_violation()
                && d.constraint().is_some_and(|c| c.contains("plan_token_id")) =>
        {
            ApiError::Domain(DbtHttpError::PlanTokenUsed)
        }
        _ => internal(e),
    }
}

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(egret_core::Error::Internal(e.into()))
}

fn not_found() -> ApiError<DbtHttpError> {
    ApiError::from(egret_core::Error::NotFound("backfill".into()))
}

/// What a rerun queued: how many days, and who made the backfill. The new runs belong to who
/// asked for the rerun; the audit names both.
pub struct Rerun {
    pub queued: i32,
    pub created_by: Uuid,
}

/// What `create` stores.
pub struct NewBackfill {
    pub project: Uuid,
    pub env: Uuid,
    pub pipeline: String,
    pub release: Uuid,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub mode: DbtBackfillMode,
    pub select_override: Option<String>,
    pub full_refresh: bool,
    pub max_parallel: i32,
    /// Approvals it waits for; 0 starts it at once.
    pub approvals_needed: i32,
    pub by: Uuid,
    /// The id of the plan token this create spends; a second create with it is refused.
    pub plan_token: Uuid,
    pub partitions: Vec<DbtPlanPartition>,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    project_id: Uuid,
    environment_id: Uuid,
    env_name: String,
    env_kind: String,
    pipeline: String,
    release_id: Uuid,
    status: String,
    from_day: NaiveDate,
    to_day: NaiveDate,
    mode: String,
    select_override: Option<String>,
    full_refresh: bool,
    max_parallel: i32,
    approvals_needed: i32,
    approved: i64,
    created_by: Uuid,
    created_by_name: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    rejected_by: Option<Uuid>,
    rejected_by_name: Option<String>,
    rejected_reason: Option<String>,
}

#[derive(FromRow)]
struct PartRow {
    partition_key: String,
    status: String,
    reason: Option<String>,
    blocked_asset: Option<String>,
    blocked_partition: Option<String>,
    run_id: Option<Uuid>,
    run_status: Option<String>,
    run_started: Option<DateTime<Utc>>,
    run_finished: Option<DateTime<Utc>>,
    run_error: Option<String>,
}

const ROW_SQL: &str = "SELECT b.id, b.project_id, b.environment_id, e.name AS env_name, \
     e.deployment_type::text AS env_kind, b.pipeline, b.release_id, b.status, b.from_day, \
     b.to_day, b.mode, b.select_override, b.full_refresh, b.max_parallel, b.approvals_needed, \
     (SELECT count(*) FROM dbt.backfill_approvals a WHERE a.backfill_id = b.id) AS approved, \
     b.created_by, COALESCE(NULLIF(cu.name, ''), cu.email::text) AS created_by_name, \
     b.created_at, b.started_at, b.finished_at, b.rejected_by, \
     COALESCE(NULLIF(ru.name, ''), ru.email::text) AS rejected_by_name, \
     b.rejected_reason \
     FROM dbt.backfills b \
     JOIN dbt.projects p ON p.id = b.project_id \
     JOIN dbt.environments e ON e.id = b.environment_id \
     JOIN users cu ON cu.id = b.created_by \
     LEFT JOIN users ru ON ru.id = b.rejected_by \
     WHERE p.workspace_id = $1 AND b.project_id = $2";

fn part_status(p: &PartRow) -> DbtBackfillPartitionStatus {
    use DbtBackfillPartitionStatus as S;
    match (p.status.as_str(), p.run_status.as_deref()) {
        ("skipped", _) => S::Skipped,
        ("blocked", _) => S::Blocked,
        ("cancelled", None) => S::Cancelled,
        (_, None) => S::Queued,
        (_, Some("queued")) => S::Queued,
        (_, Some("running")) => S::Running,
        (_, Some("success")) => S::Success,
        (_, Some("cancelled")) => S::Cancelled,
        _ => S::Error,
    }
}

fn partitions_of(rows: &[PartRow]) -> Vec<DbtBackfillPartition> {
    rows.iter()
        .map(|p| {
            let started = p.run_started;
            let finished = p.run_finished;
            DbtBackfillPartition {
                key: p.partition_key.clone(),
                status: part_status(p),
                run_id: p.run_id,
                started_at: started,
                finished_at: finished,
                duration_s: match (started, finished) {
                    (Some(a), Some(b)) => Some((b - a).num_milliseconds() as f64 / 1000.0),
                    _ => None,
                },
                error_short: p
                    .run_error
                    .as_deref()
                    .map(|e| e.chars().take(200).collect()),
                reason: match p.reason.as_deref() {
                    Some("already_built") => Some(DbtPlanReason::AlreadyBuilt),
                    Some("asset_not_ready") => Some(DbtPlanReason::AssetNotReady),
                    _ => None,
                },
                blocked_by: match (&p.blocked_asset, &p.blocked_partition) {
                    (Some(a), Some(k)) => Some(DbtPlanBlockedBy {
                        asset: a.clone(),
                        partition: k.clone(),
                    }),
                    _ => None,
                },
            }
        })
        .collect()
}

fn progress(parts: &[DbtBackfillPartition]) -> DbtBackfillProgress {
    use DbtBackfillPartitionStatus as S;
    let n = |s: S| parts.iter().filter(|p| p.status == s).count() as i32;
    DbtBackfillProgress {
        total: parts.len() as i32,
        done: n(S::Success),
        failed: n(S::Error),
        running: n(S::Running),
        queued: n(S::Queued),
        skipped: n(S::Skipped),
        blocked: n(S::Blocked),
    }
}

/// `active` is only what nobody decided against: whether it is queued, running or over is read
/// from its partitions.
fn status_of(stored: &str, parts: &[DbtBackfillPartition]) -> DbtBackfillStatus {
    use DbtBackfillPartitionStatus as S;
    match stored {
        "awaiting_approval" => return DbtBackfillStatus::AwaitingApproval,
        "cancelled" => return DbtBackfillStatus::Cancelled,
        "rejected" => return DbtBackfillStatus::Rejected,
        "paused" => return DbtBackfillStatus::Paused,
        _ => {}
    }
    let has = |s: S| parts.iter().any(|p| p.status == s);
    if has(S::Running) {
        return DbtBackfillStatus::Running;
    }
    if has(S::Queued) {
        return if has(S::Success) || has(S::Error) {
            DbtBackfillStatus::Running
        } else {
            DbtBackfillStatus::Queued
        };
    }
    match (has(S::Success), has(S::Error)) {
        // Every day was cancelled before it ran: nothing succeeded.
        (false, false) if has(S::Cancelled) => DbtBackfillStatus::Cancelled,
        (_, false) => DbtBackfillStatus::Succeeded,
        (true, true) => DbtBackfillStatus::PartiallyFailed,
        (false, true) => DbtBackfillStatus::Failed,
    }
}

#[derive(Clone)]
pub struct BackfillRepo {
    db: Db,
}

impl BackfillRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Stores a backfill and its partitions. Refused with `backfill_overlap` while another one of
    /// the pipeline in this environment is still going over any day of the range.
    pub async fn create(&self, ws: Uuid, nb: &NewBackfill) -> DbtResult<Uuid> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.projects WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
        )
        .bind(nb.project)
        .bind(ws)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        if found.is_none() {
            return Err(not_found());
        }
        // A plan starts one backfill, even after that one has finished.
        let used: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.backfills WHERE plan_token_id = $1)",
        )
        .bind(nb.plan_token)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        if used {
            return Err(ApiError::Domain(DbtHttpError::PlanTokenUsed));
        }
        let overlap: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.backfills WHERE environment_id = $1 AND pipeline = $2 \
             AND status IN ('awaiting_approval','active','paused') AND finished_at IS NULL \
             AND from_day <= $4 AND to_day >= $3)",
        )
        .bind(nb.env)
        .bind(&nb.pipeline)
        .bind(nb.from)
        .bind(nb.to)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        if overlap {
            return Err(ApiError::Domain(DbtHttpError::BackfillOverlap));
        }
        let waits = nb.approvals_needed > 0;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.backfills (project_id, environment_id, pipeline, release_id, status, \
             from_day, to_day, mode, select_override, full_refresh, max_parallel, approvals_needed, \
             created_by, plan_token_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) \
             RETURNING id",
        )
        .bind(nb.project)
        .bind(nb.env)
        .bind(&nb.pipeline)
        .bind(nb.release)
        .bind(if waits { "awaiting_approval" } else { "active" })
        .bind(nb.from)
        .bind(nb.to)
        .bind(match nb.mode {
            DbtBackfillMode::All => "all",
            DbtBackfillMode::Missing => "missing",
        })
        .bind(&nb.select_override)
        .bind(nb.full_refresh)
        .bind(nb.max_parallel)
        .bind(nb.approvals_needed)
        .bind(nb.by)
        .bind(nb.plan_token)
        .fetch_one(&mut *tx)
        .await
        .map_err(insert_error)?;
        for p in &nb.partitions {
            let (status, reason) = match (p.action, p.reason) {
                (DbtPlanAction::Build, _) => ("queued", None),
                (DbtPlanAction::Skip, _) => ("skipped", Some("already_built")),
                (DbtPlanAction::Blocked, _) => ("blocked", Some("asset_not_ready")),
            };
            sqlx::query(
                "INSERT INTO dbt.backfill_partitions (backfill_id, partition_key, status, reason, \
                 blocked_asset, blocked_partition) VALUES ($1,$2,$3,$4,$5,$6)",
            )
            .bind(id)
            .bind(&p.key)
            .bind(status)
            .bind(reason)
            .bind(p.blocked_by.as_ref().map(|b| b.asset.clone()))
            .bind(p.blocked_by.as_ref().map(|b| b.partition.clone()))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(id)
    }

    async fn row(&self, ws: Uuid, project: Uuid, id: Uuid) -> DbtResult<Row> {
        sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!("{ROW_SQL} AND b.id = $3")))
            .bind(ws)
            .bind(project)
            .bind(id)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)?
            .ok_or_else(not_found)
    }

    async fn parts(&self, id: Uuid) -> DbtResult<Vec<PartRow>> {
        sqlx::query_as::<_, PartRow>(
            "SELECT bp.partition_key, bp.status, bp.reason, bp.blocked_asset, bp.blocked_partition, \
             bp.run_id, jr.status::text AS run_status, jr.started_at AS run_started, \
             jr.finished_at AS run_finished, jr.error AS run_error \
             FROM dbt.backfill_partitions bp LEFT JOIN dbt.job_runs jr ON jr.id = bp.run_id \
             WHERE bp.backfill_id = $1 ORDER BY bp.partition_key",
        )
        .bind(id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    fn dto(
        row: Row,
        parts: &[PartRow],
        with_partitions: bool,
        show_select: bool,
    ) -> DbtBackfillDto {
        let list = partitions_of(parts);
        let status = status_of(&row.status, &list);
        let progress = progress(&list);
        let finished_at = row.finished_at.or_else(|| {
            matches!(
                status,
                DbtBackfillStatus::Succeeded
                    | DbtBackfillStatus::PartiallyFailed
                    | DbtBackfillStatus::Failed
            )
            .then(|| list.iter().filter_map(|p| p.finished_at).max())
            .flatten()
        });
        DbtBackfillDto {
            id: row.id,
            project_id: row.project_id,
            pipeline: row.pipeline,
            env: DbtEnvRef {
                id: row.environment_id,
                name: row.env_name,
                deployment_type: if row.env_kind == "production" {
                    DbtDeploymentType::Production
                } else {
                    DbtDeploymentType::Staging
                },
            },
            release_id: row.release_id,
            status,
            range: DbtDateRange {
                from: row.from_day,
                to: row.to_day,
            },
            mode: if row.mode == "missing" {
                DbtBackfillMode::Missing
            } else {
                DbtBackfillMode::All
            },
            // A selector is what a person chose to run: shown to whoever may run it, as `vars` are.
            select_override: row.select_override.filter(|_| show_select),
            full_refresh: row.full_refresh,
            max_parallel: row.max_parallel,
            progress,
            partitions: with_partitions.then_some(list),
            approval: (row.approvals_needed > 0).then(|| DbtBackfillApproval {
                required: true,
                needed: row.approvals_needed,
                approved: row.approved as i32,
                rejected_by: row.rejected_by.map(|id| DbtUserRef {
                    id,
                    display_name: row.rejected_by_name.clone().unwrap_or_default(),
                }),
                // `reject` sets the reason and `finished_at` in one statement.
                reject_reason: row.rejected_reason.clone(),
                rejected_at: row.rejected_by.and(row.finished_at),
            }),
            pool: None,
            created_by: DbtUserRef {
                id: row.created_by,
                display_name: row.created_by_name.unwrap_or_default(),
            },
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at,
        }
    }

    pub async fn get(
        &self,
        ws: Uuid,
        project: Uuid,
        id: Uuid,
        show_select: bool,
    ) -> DbtResult<DbtBackfillDto> {
        let row = self.row(ws, project, id).await?;
        let parts = self.parts(id).await?;
        Ok(Self::dto(row, &parts, true, show_select))
    }

    /// Newest first. `status` is read from the partitions, so the page is filled from as many
    /// rows as it takes.
    #[allow(clippy::too_many_arguments)]
    pub async fn list(
        &self,
        ws: Uuid,
        project: Uuid,
        pipeline: Option<&str>,
        env: Option<Uuid>,
        status: &[DbtBackfillStatus],
        with_partitions: bool,
        limit: usize,
        cursor: Option<(DateTime<Utc>, Uuid)>,
        show_select: bool,
    ) -> DbtResult<DbtBackfillPage> {
        let mut after = cursor;
        let mut items: Vec<DbtBackfillDto> = Vec::new();
        let mut more = false;
        'pages: loop {
            let chunk: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "{ROW_SQL} AND ($3::text IS NULL OR b.pipeline = $3) \
                 AND ($4::uuid IS NULL OR b.environment_id = $4) \
                 AND ($5::timestamptz IS NULL OR (b.created_at, b.id) < ($5, $6)) \
                 ORDER BY b.created_at DESC, b.id DESC LIMIT 100"
            )))
            .bind(ws)
            .bind(project)
            .bind(pipeline)
            .bind(env)
            .bind(after.map(|c| c.0))
            .bind(after.map(|c| c.1).unwrap_or_default())
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)?;
            let last_page = chunk.len() < 100;
            for row in chunk {
                after = Some((row.created_at, row.id));
                let id = row.id;
                let parts = self.parts(id).await?;
                let dto = Self::dto(row, &parts, with_partitions, show_select);
                if !status.is_empty() && !status.contains(&dto.status) {
                    continue;
                }
                if items.len() == limit {
                    more = true;
                    break 'pages;
                }
                items.push(dto);
            }
            if last_page {
                break;
            }
        }
        let next_cursor = more
            .then(|| items.last())
            .flatten()
            .map(|b| format!("{}_{}", b.created_at.timestamp_micros(), b.id));
        Ok(DbtBackfillPage { items, next_cursor })
    }

    /// The environment a backfill runs in, for the access check.
    pub async fn env_of(&self, ws: Uuid, project: Uuid, id: Uuid) -> DbtResult<Uuid> {
        Ok(self.row(ws, project, id).await?.environment_id)
    }

    /// Runs of the backfill that have not ended.
    pub async fn open_runs(&self, id: Uuid, include_running: bool) -> DbtResult<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT jr.id FROM dbt.backfill_partitions bp JOIN dbt.job_runs jr ON jr.id = bp.run_id \
             WHERE bp.backfill_id = $1 AND (jr.status::text = 'queued' \
               OR ($2 AND jr.status::text = 'running'))",
        )
        .bind(id)
        .bind(include_running)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Withdraws a backfill that is waiting or going: the days that got no run are cancelled.
    /// `backfill_not_active` once it is over, however it ended.
    pub async fn cancel(&self, ws: Uuid, project: Uuid, id: Uuid) -> DbtResult<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        self.locked(&mut tx, ws, project, id).await?;
        let row = self.row(ws, project, id).await?;
        let parts = self.parts(id).await?;
        let status = status_of(&row.status, &partitions_of(&parts));
        if !matches!(
            status,
            DbtBackfillStatus::AwaitingApproval
                | DbtBackfillStatus::Queued
                | DbtBackfillStatus::Running
                | DbtBackfillStatus::Paused
        ) {
            return Err(ApiError::Domain(DbtHttpError::BackfillNotActive));
        }
        sqlx::query(
            "UPDATE dbt.backfill_partitions SET status = 'cancelled' \
             WHERE backfill_id = $1 AND status = 'queued' AND run_id IS NULL",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.backfills SET status = 'cancelled', finished_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    async fn locked(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        ws: Uuid,
        project: Uuid,
        id: Uuid,
    ) -> DbtResult<()> {
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT b.id FROM dbt.backfills b JOIN dbt.projects p ON p.id = b.project_id \
             WHERE b.id = $1 AND b.project_id = $2 AND p.workspace_id = $3 FOR UPDATE OF b",
        )
        .bind(id)
        .bind(project)
        .bind(ws)
        .fetch_optional(&mut **tx)
        .await
        .map_err(internal)?;
        found.map(|_| ()).ok_or_else(not_found)
    }

    /// Stops starting partitions; the runs under way finish. Pausing a paused backfill is a no-op.
    pub async fn pause(&self, ws: Uuid, project: Uuid, id: Uuid) -> DbtResult<()> {
        self.set_paused(ws, project, id, true).await
    }

    /// Starts handing out partitions again. Resuming one that is not paused is a no-op.
    pub async fn resume(&self, ws: Uuid, project: Uuid, id: Uuid) -> DbtResult<()> {
        self.set_paused(ws, project, id, false).await
    }

    async fn set_paused(&self, ws: Uuid, project: Uuid, id: Uuid, pause: bool) -> DbtResult<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        self.locked(&mut tx, ws, project, id).await?;
        let row = self.row(ws, project, id).await?;
        let status = status_of(&row.status, &partitions_of(&self.parts(id).await?));
        match status {
            DbtBackfillStatus::AwaitingApproval => {
                return Err(ApiError::Domain(DbtHttpError::BackfillAwaitingApproval))
            }
            DbtBackfillStatus::Paused | DbtBackfillStatus::Queued | DbtBackfillStatus::Running => {}
            _ => return Err(ApiError::Domain(DbtHttpError::BackfillNotActive)),
        }
        let (from, to) = if pause {
            ("active", "paused")
        } else {
            ("paused", "active")
        };
        sqlx::query("UPDATE dbt.backfills SET status = $3 WHERE id = $1 AND status = $2")
            .bind(id)
            .bind(from)
            .bind(to)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Queues again the partition `only`, or every one that failed. A partition whose run is
    /// still going is `partition_running`; one that got no run because it was skipped or blocked
    /// is not a rerun. Returns how many were queued.
    pub async fn rerun(
        &self,
        ws: Uuid,
        project: Uuid,
        id: Uuid,
        only: Option<&str>,
        by: Uuid,
    ) -> DbtResult<Rerun> {
        use DbtBackfillPartitionStatus as S;
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        self.locked(&mut tx, ws, project, id).await?;
        let row = self.row(ws, project, id).await?;
        let rows = self.parts(id).await?;
        let list = partitions_of(&rows);
        match status_of(&row.status, &list) {
            DbtBackfillStatus::AwaitingApproval => {
                return Err(ApiError::Domain(DbtHttpError::BackfillAwaitingApproval))
            }
            DbtBackfillStatus::Cancelled | DbtBackfillStatus::Rejected => {
                return Err(ApiError::Domain(DbtHttpError::BackfillNotActive))
            }
            _ => {}
        }
        let keys: Vec<String> = match only {
            Some(key) => {
                let p = list.iter().find(|p| p.key == key).ok_or_else(not_found)?;
                match (p.status, p.run_id) {
                    (S::Skipped | S::Blocked, _) => {
                        return Err(ApiError::Domain(DbtHttpError::Validation(
                            "a skipped or blocked partition has no run to repeat",
                        )))
                    }
                    (S::Queued | S::Running, Some(_)) => {
                        return Err(ApiError::Domain(DbtHttpError::PartitionRunning))
                    }
                    // Waiting for its turn already.
                    (S::Queued, None) => Vec::new(),
                    _ => vec![key.to_string()],
                }
            }
            None => list
                .iter()
                .filter(|p| p.status == S::Error)
                .map(|p| p.key.clone())
                .collect(),
        };
        if !keys.is_empty() {
            // The days were confirmed against one release: opening them again after the
            // environment moved on would only have them cancelled, and the error lost.
            let moved: bool = sqlx::query_scalar(
                "SELECT e.release_id IS DISTINCT FROM b.release_id FROM dbt.backfills b \
                 JOIN dbt.environments e ON e.id = b.environment_id WHERE b.id = $1",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            if moved {
                return Err(ApiError::Domain(DbtHttpError::BackfillReleaseChanged));
            }
            sqlx::query(
                "UPDATE dbt.backfill_partitions SET status = 'queued', run_id = NULL, rerun_by = $3 \
                 WHERE backfill_id = $1 AND partition_key = ANY($2)",
            )
            .bind(id)
            .bind(&keys)
            .bind(by)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            sqlx::query("UPDATE dbt.backfills SET finished_at = NULL WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(Rerun {
            queued: keys.len() as i32,
            created_by: row.created_by,
        })
    }

    /// One approval. The requester cannot give it (`self_approval`) and nobody gives it twice.
    /// Returns whether this approval started the backfill.
    pub async fn approve(&self, ws: Uuid, project: Uuid, id: Uuid, user: Uuid) -> DbtResult<bool> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        self.locked(&mut tx, ws, project, id).await?;
        let (status, by, needed): (String, Uuid, i32) = sqlx::query_as(
            "SELECT status, created_by, approvals_needed FROM dbt.backfills WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        if status != "awaiting_approval" {
            return Err(ApiError::Domain(DbtHttpError::BackfillNotAwaitingApproval));
        }
        if by == user {
            return Err(ApiError::Domain(DbtHttpError::SelfApproval));
        }
        let n = sqlx::query(
            "INSERT INTO dbt.backfill_approvals (backfill_id, user_id) VALUES ($1, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        if n == 0 {
            return Err(ApiError::from(egret_core::Error::Conflict(
                "you already decided on this backfill".into(),
            )));
        }
        let approved: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.backfill_approvals WHERE backfill_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let go = approved >= i64::from(needed);
        if go {
            sqlx::query("UPDATE dbt.backfills SET status = 'active' WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(go)
    }

    /// A rejection ends it: its days get no run.
    pub async fn reject(
        &self,
        ws: Uuid,
        project: Uuid,
        id: Uuid,
        user: Uuid,
        reason: &str,
    ) -> DbtResult<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        self.locked(&mut tx, ws, project, id).await?;
        let (status, by): (String, Uuid) =
            sqlx::query_as("SELECT status, created_by FROM dbt.backfills WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
        if status != "awaiting_approval" {
            return Err(ApiError::Domain(DbtHttpError::BackfillNotAwaitingApproval));
        }
        if by == user {
            return Err(ApiError::Domain(DbtHttpError::SelfApproval));
        }
        sqlx::query(
            "UPDATE dbt.backfill_partitions SET status = 'cancelled' \
             WHERE backfill_id = $1 AND status = 'queued'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.backfills SET status = 'rejected', rejected_by = $2, rejected_reason = $3, \
             finished_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(user)
        .bind(reason)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }
}

/// Gives every active backfill the runs it has room for. Called from the job runner's tick, so a
/// run that ends makes room for the next day within a tick.
pub async fn advance(runner: &crate::job_runner::JobRunner) -> DbtResult<()> {
    let db = &runner.repo.db();
    let only_workspace = runner.only_workspace();
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT b.id FROM dbt.backfills b JOIN dbt.projects p ON p.id = b.project_id \
         WHERE b.status = 'active' AND b.finished_at IS NULL \
         AND ($1::uuid IS NULL OR p.workspace_id = $1) ORDER BY b.created_at",
    )
    .bind(only_workspace)
    .fetch_all(&db.pool)
    .await
    .map_err(internal)?;
    for id in ids {
        if let Err(e) = advance_one(runner, id).await {
            tracing::warn!(backfill = %id, error = ?e, "advancing a backfill failed");
        }
    }
    Ok(())
}

#[derive(FromRow)]
struct Live {
    project_id: Uuid,
    environment_id: Uuid,
    pipeline: String,
    release_id: Uuid,
    select_override: Option<String>,
    full_refresh: bool,
    max_parallel: i32,
    created_by: Uuid,
    env_release: Option<Uuid>,
    env_kind: String,
}

async fn advance_one(runner: &crate::job_runner::JobRunner, id: Uuid) -> DbtResult<()> {
    let db = &runner.repo.db();
    // One advancer at a time per backfill, whichever replica it is. The key-share lock on the row
    // below makes a cancel (which takes the row `FOR UPDATE`) wait until the runs made here are
    // recorded, so it finds them and none slips through; it does not block this function's own
    // updates, which touch no key column.
    let mut guard = db.pool.begin().await.map_err(internal)?;
    let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 1))")
        .bind(format!("dbt-backfill:{id}"))
        .fetch_one(&mut *guard)
        .await
        .map_err(internal)?;
    if !got {
        return Ok(());
    }
    let Some(b): Option<Live> = sqlx::query_as(
        "SELECT b.project_id, b.environment_id, b.pipeline, b.release_id, b.select_override, \
         b.full_refresh, b.max_parallel, b.created_by, e.release_id AS env_release, \
         e.deployment_type::text AS env_kind \
         FROM dbt.backfills b JOIN dbt.environments e ON e.id = b.environment_id \
         WHERE b.id = $1 AND b.status = 'active' FOR KEY SHARE OF b",
    )
    .bind(id)
    .fetch_optional(&mut *guard)
    .await
    .map_err(internal)?
    else {
        return Ok(());
    };
    let drop_queued = |why: &'static str| {
        let _ = why;
        sqlx::query(
            "UPDATE dbt.backfill_partitions SET status = 'cancelled' \
             WHERE backfill_id = $1 AND status = 'queued' AND run_id IS NULL",
        )
        .bind(id)
    };
    // The days were planned against one release: if the environment moved on, the rest is not
    // what was confirmed.
    let spec = PipelineRepo::new(db.clone())
        .get(b.release_id, &b.pipeline)
        .await?
        .and_then(|s| if s.invalid() { None } else { s.spec });
    let spec = match (spec, b.env_release == Some(b.release_id)) {
        (Some(s), true) => s,
        _ => {
            drop_queued("release_changed")
                .execute(&db.pool)
                .await
                .map_err(internal)?;
            return settle(db, id).await;
        }
    };
    let busy: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.backfill_partitions bp JOIN dbt.job_runs jr ON jr.id = bp.run_id \
         WHERE bp.backfill_id = $1 AND jr.status::text IN ('queued','running')",
    )
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .map_err(internal)?;
    let room = (i64::from(b.max_parallel) - busy).max(0);
    let next: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT partition_key, rerun_by FROM dbt.backfill_partitions \
         WHERE backfill_id = $1 AND status = 'queued' AND run_id IS NULL \
         ORDER BY partition_key LIMIT $2",
    )
    .bind(id)
    .bind(room)
    .fetch_all(&db.pool)
    .await
    .map_err(internal)?;
    let kind = if b.env_kind == "production" {
        DbtDeploymentType::Production
    } else {
        DbtDeploymentType::Staging
    };
    let runs = PipelineRunRepo::new(db.clone());
    for (key, rerun_by) in next {
        // `confirm` was checked when the backfill was created.
        let req = DbtRunPipelineRequest {
            partition: Some(key.clone()),
            full_refresh: Some(b.full_refresh),
            vars: None,
            confirm: Some(b.pipeline.clone()),
        };
        let planned = match crate::pipeline_run::plan_with(
            &spec,
            &req,
            kind,
            Utc::now(),
            b.select_override.as_deref(),
        ) {
            // The list in `egret.yml` is read now: a macro removed since the backfill was
            // created cancels the partition like a plan that no longer works.
            Ok(p) => crate::pipeline_run::allow_macros(db, b.project_id, &p)
                .await
                .map(|()| p),
            Err(e) => Err(e),
        };
        let plan = match planned {
            Ok(p) => p,
            Err(_) => {
                sqlx::query(
                    "UPDATE dbt.backfill_partitions SET status = 'cancelled' \
                     WHERE backfill_id = $1 AND partition_key = $2",
                )
                .bind(id)
                .bind(&key)
                .execute(&db.pool)
                .await
                .map_err(internal)?;
                continue;
            }
        };
        let engine = runner.engine_route(b.environment_id, &b.pipeline).await;
        match runs
            .create_on(
                engine.is_some(),
                b.project_id,
                b.environment_id,
                &b.pipeline,
                spec.on_overlap,
                &plan,
                // A day run again is the run of who asked for it again.
                RunBy::User(rerun_by.unwrap_or(b.created_by)),
                None,
                None,
            )
            .await?
        {
            Ok(run) => {
                sqlx::query("UPDATE dbt.job_runs SET backfill_id = $2 WHERE id = $1")
                    .bind(run)
                    .bind(id)
                    .execute(&db.pool)
                    .await
                    .map_err(internal)?;
                sqlx::query(
                    "UPDATE dbt.backfill_partitions SET run_id = $3 \
                     WHERE backfill_id = $1 AND partition_key = $2",
                )
                .bind(id)
                .bind(&key)
                .bind(run)
                .execute(&db.pool)
                .await
                .map_err(internal)?;
                sqlx::query("UPDATE dbt.backfills SET started_at = COALESCE(started_at, now()) WHERE id = $1")
                    .bind(id)
                    .execute(&db.pool)
                    .await
                    .map_err(internal)?;
                // The row is whole now: the engine's `StartRun` binds it.
                if let Some(ws) = engine {
                    runner
                        .engine_launch(ws, b.environment_id, &b.pipeline, run)
                        .await;
                }
            }
            // Somebody else's run holds the day: ask again next tick.
            Err(Refused::PartitionRunning | Refused::Overlap | Refused::AlreadyTriggered) => {}
        }
    }
    settle(db, id).await?;
    guard.commit().await.map_err(internal)
}

/// Marks the backfill over once no day is left to run or running.
async fn settle(db: &Db, id: Uuid) -> DbtResult<()> {
    sqlx::query(
        "UPDATE dbt.backfills b SET finished_at = now() WHERE b.id = $1 AND b.finished_at IS NULL \
         AND NOT EXISTS (SELECT 1 FROM dbt.backfill_partitions bp \
              LEFT JOIN dbt.job_runs jr ON jr.id = bp.run_id \
              WHERE bp.backfill_id = b.id AND bp.status = 'queued' \
                AND (bp.run_id IS NULL OR jr.status::text IN ('queued','running')))",
    )
    .bind(id)
    .execute(&db.pool)
    .await
    .map_err(internal)?;
    Ok(())
}
