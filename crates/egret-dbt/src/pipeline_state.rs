//! P4.4 state of a pipeline in one environment: the pause switch and the partition grid.
//!
//! `dbt.partition_state` is written by a trigger on `dbt.job_runs` (migration 0276), so this
//! module only reads it. A `missing` key is generated here, never stored.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::http::ApiError;
use egret_dbt_api::{DbtPartitionDto, DbtPartitionStatus, DbtPipelinePauseState, DbtUserRef};
use egret_metastore::Db;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};

/// Most keys one listing returns.
pub const MAX_KEYS: i64 = 400;
/// Longest pause reason kept; a longer one is cut.
pub const MAX_REASON: usize = 200;

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(egret_core::Error::Internal(e.into()))
}

/// The keys `from..=to` that exist for a pipeline starting at `start`, oldest first.
/// `range_too_large` when the range holds more than 400 days; a `from` after `to` is
/// `partition_invalid`.
pub fn keys(from: NaiveDate, to: NaiveDate, start: NaiveDate) -> DbtResult<Vec<NaiveDate>> {
    if from > to {
        return Err(ApiError::Domain(DbtHttpError::PartitionInvalid));
    }
    if (to - from).num_days() + 1 > MAX_KEYS {
        return Err(ApiError::Domain(DbtHttpError::RangeTooLarge));
    }
    let first = from.max(start);
    let mut out = Vec::new();
    let mut d = first;
    while d <= to {
        out.push(d);
        // `NaiveDate` has a last day, and `+= Duration` panics past it.
        match d.succ_opt() {
            Some(next) => d = next,
            None => break,
        }
    }
    Ok(out)
}

pub fn status_of(s: &str) -> DbtPartitionStatus {
    match s {
        "ready" => DbtPartitionStatus::Ready,
        "running" => DbtPartitionStatus::Running,
        "queued" => DbtPartitionStatus::Queued,
        "failed" => DbtPartitionStatus::Failed,
        "waiting_asset" => DbtPartitionStatus::WaitingAsset,
        _ => DbtPartitionStatus::Missing,
    }
}

type Row = (
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<DateTime<Utc>>,
    Option<f64>,
    Option<String>,
    Option<Uuid>,
);

type PauseRow = (bool, Option<Uuid>, Option<String>, Option<DateTime<Utc>>);

pub struct PipelineStateRepo {
    db: Db,
}

#[derive(sqlx::FromRow)]
struct FailedRow {
    environment_id: Uuid,
    pipeline_name: String,
    id: Uuid,
    status: String,
    finished_at: DateTime<Utc>,
    error: Option<String>,
}

/// The latest finished run of a pipeline in an environment, when it failed.
#[derive(Debug, Clone)]
pub struct FailedRun {
    pub run_id: Uuid,
    pub timed_out: bool,
    pub finished_at: DateTime<Utc>,
    pub error: Option<String>,
}

impl PipelineStateRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// One item per key of `keys`, `missing` where nothing was ever run.
    pub async fn grid(
        &self,
        env: Uuid,
        pipeline: &str,
        keys: &[NaiveDate],
    ) -> DbtResult<Vec<DbtPartitionDto>> {
        let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
            return Ok(Vec::new());
        };
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT partition_key, status, run_id, release_id, finished_at, duration_s, \
                    error_short, backfill_id \
             FROM dbt.partition_state \
             WHERE environment_id = $1 AND pipeline = $2 AND partition_key BETWEEN $3 AND $4",
        )
        .bind(env)
        .bind(pipeline)
        .bind(first.to_string())
        .bind(last.to_string())
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut by_key: HashMap<String, Row> = rows.into_iter().map(|r| (r.0.clone(), r)).collect();
        Ok(keys
            .iter()
            .map(|k| {
                let key = k.to_string();
                match by_key.remove(&key) {
                    Some((_, s, run_id, release_id, finished_at, duration_s, error_short, b)) => {
                        DbtPartitionDto {
                            key,
                            status: status_of(&s),
                            run_id,
                            release_id,
                            finished_at,
                            duration_s,
                            error_short,
                            backfill_id: b,
                        }
                    }
                    None => DbtPartitionDto {
                        key,
                        status: DbtPartitionStatus::Missing,
                        run_id: None,
                        release_id: None,
                        finished_at: None,
                        duration_s: None,
                        error_short: None,
                        backfill_id: None,
                    },
                }
            })
            .collect())
    }

    /// The status of every stored partition of the given pipelines within `from..=to`, for
    /// several environments in one query. A key that is not in the map was never run.
    pub async fn statuses(
        &self,
        envs: &[Uuid],
        pipelines: &[String],
        from: NaiveDate,
        to: NaiveDate,
    ) -> DbtResult<HashMap<(Uuid, String), HashMap<String, DbtPartitionStatus>>> {
        let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
            "SELECT environment_id, pipeline, partition_key, status FROM dbt.partition_state \
             WHERE environment_id = ANY($1) AND pipeline = ANY($2) \
               AND partition_key BETWEEN $3 AND $4",
        )
        .bind(envs)
        .bind(pipelines)
        .bind(from.to_string())
        .bind(to.to_string())
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut out: HashMap<(Uuid, String), HashMap<String, DbtPartitionStatus>> = HashMap::new();
        for (env, pipeline, key, status) in rows {
            out.entry((env, pipeline))
                .or_default()
                .insert(key, status_of(&status));
        }
        Ok(out)
    }

    /// The pipelines whose latest finished run in an environment ended in `error` or
    /// `timed_out` and finished at or after `since`, one query for all of `envs`, with that run.
    /// A cancelled run is neither a success nor a failure here, and a failure older than `since`
    /// that nothing re-ran is no longer reported. The `environment_id` + `finished_at >= since`
    /// range is served by the partial index `dbt_job_runs_pipeline_finished` (0289), so only the
    /// recent runs are sorted. `error` is the run's stored text, not yet made fit to show.
    pub async fn last_run_failed(
        &self,
        envs: &[Uuid],
        since: DateTime<Utc>,
    ) -> DbtResult<HashMap<(Uuid, String), FailedRun>> {
        let rows: Vec<FailedRow> = sqlx::query_as(
            "SELECT environment_id, pipeline_name, id, status, finished_at, error FROM ( \
                    SELECT DISTINCT ON (environment_id, pipeline_name) \
                           environment_id, pipeline_name, id, status, finished_at, error \
                    FROM dbt.job_runs \
                    WHERE environment_id = ANY($1) AND pipeline_name IS NOT NULL \
                      AND status IN ('success','error','timed_out') AND finished_at >= $2 \
                    ORDER BY environment_id, pipeline_name, finished_at DESC, id DESC) l \
                 WHERE status IN ('error','timed_out')",
        )
        .bind(envs)
        .bind(since)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                (
                    (r.environment_id, r.pipeline_name),
                    FailedRun {
                        run_id: r.id,
                        timed_out: r.status == "timed_out",
                        finished_at: r.finished_at,
                        error: r.error,
                    },
                )
            })
            .collect())
    }

    /// Pause. Already paused stays as it was (who and when are kept): the call is idempotent.
    /// The flag is true when this call changed the state, which decides whether it is audited:
    /// two pauses at once change it once, and only one of them sees `true`.
    pub async fn pause(
        &self,
        env: Uuid,
        project: Uuid,
        pipeline: &str,
        user: Uuid,
        reason: Option<&str>,
    ) -> DbtResult<(DbtPipelinePauseState, bool)> {
        let reason: Option<String> = reason
            .map(|r| r.trim().chars().take(MAX_REASON).collect::<String>())
            .filter(|r| !r.is_empty());
        let changed = sqlx::query(
            "INSERT INTO dbt.pipeline_env_state \
                 (environment_id, project_id, pipeline, paused, paused_by, paused_at, reason) \
             VALUES ($1, $2, $3, true, $4, now(), $5) \
             ON CONFLICT (environment_id, pipeline) DO UPDATE SET \
                 paused = true, paused_by = EXCLUDED.paused_by, paused_at = EXCLUDED.paused_at, \
                 reason = EXCLUDED.reason \
             WHERE NOT dbt.pipeline_env_state.paused",
        )
        .bind(env)
        .bind(project)
        .bind(pipeline)
        .bind(user)
        .bind(reason)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected()
            > 0;
        Ok((self.state(env, pipeline).await?, changed))
    }

    /// Resume. The flag is true when this call changed the state (see [`Self::pause`]).
    pub async fn resume(
        &self,
        env: Uuid,
        pipeline: &str,
    ) -> DbtResult<(DbtPipelinePauseState, bool)> {
        let changed = sqlx::query(
            "UPDATE dbt.pipeline_env_state SET paused = false, paused_by = NULL, \
                 paused_at = NULL, reason = NULL \
             WHERE environment_id = $1 AND pipeline = $2 AND paused",
        )
        .bind(env)
        .bind(pipeline)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected()
            > 0;
        Ok((self.state(env, pipeline).await?, changed))
    }

    /// Every paused pipeline of an environment, by name; a pipeline that is not in the map runs.
    pub async fn paused_in(&self, env: Uuid) -> DbtResult<HashMap<String, DbtPipelinePauseState>> {
        type NamedRow = (String, Option<Uuid>, Option<String>, Option<DateTime<Utc>>);
        let rows: Vec<NamedRow> = sqlx::query_as(
            "SELECT s.pipeline, s.paused_by, COALESCE(NULLIF(u.name, ''), u.email::text), \
                        s.paused_at \
                 FROM dbt.pipeline_env_state s LEFT JOIN users u ON u.id = s.paused_by \
                 WHERE s.environment_id = $1 AND s.paused",
        )
        .bind(env)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(name, by, who, at)| {
                (
                    name,
                    DbtPipelinePauseState {
                        paused: true,
                        paused_by: by.map(|id| DbtUserRef {
                            id,
                            display_name: who.unwrap_or_default(),
                        }),
                        paused_at: at,
                    },
                )
            })
            .collect())
    }

    pub async fn state(&self, env: Uuid, pipeline: &str) -> DbtResult<DbtPipelinePauseState> {
        let row: Option<PauseRow> = sqlx::query_as(
            "SELECT s.paused, s.paused_by, COALESCE(NULLIF(u.name, ''), u.email::text), \
                        s.paused_at \
                 FROM dbt.pipeline_env_state s LEFT JOIN users u ON u.id = s.paused_by \
                 WHERE s.environment_id = $1 AND s.pipeline = $2",
        )
        .bind(env)
        .bind(pipeline)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(match row {
            Some((true, by, name, at)) => DbtPipelinePauseState {
                paused: true,
                paused_by: by.map(|id| DbtUserRef {
                    id,
                    display_name: name.unwrap_or_default(),
                }),
                paused_at: at,
            },
            _ => DbtPipelinePauseState {
                paused: false,
                paused_by: None,
                paused_at: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn keys_start_at_the_pipeline_start_and_cap_at_400() {
        let k = keys(d("2026-03-01"), d("2026-03-03"), d("2026-01-01")).unwrap();
        assert_eq!(k, vec![d("2026-03-01"), d("2026-03-02"), d("2026-03-03")]);
        let k = keys(d("2026-03-01"), d("2026-03-03"), d("2026-03-03")).unwrap();
        assert_eq!(k, vec![d("2026-03-03")]);
        assert!(keys(d("2026-03-01"), d("2026-03-03"), d("2026-04-01"))
            .unwrap()
            .is_empty());
        assert_eq!(
            keys(d("2025-01-01"), d("2025-12-31"), d("2020-01-01"))
                .unwrap()
                .len(),
            365
        );
        let from = d("2025-01-01");
        assert!(keys(from, from + Duration::days(399), from).is_ok());
        assert!(matches!(
            keys(from, from + Duration::days(400), from),
            Err(ApiError::Domain(DbtHttpError::RangeTooLarge))
        ));
        assert!(matches!(
            keys(d("2026-03-04"), d("2026-03-03"), from),
            Err(ApiError::Domain(DbtHttpError::PartitionInvalid))
        ));
    }
    /// `NaiveDate` has a first and a last day; a range that ends on one of them must not panic.
    #[test]
    fn keys_stop_at_the_last_day_a_date_can_hold() {
        let k = keys(
            NaiveDate::MAX - Duration::days(2),
            NaiveDate::MAX,
            d("2026-01-01"),
        )
        .unwrap();
        assert_eq!(k.len(), 3);
        assert_eq!(k.last(), Some(&NaiveDate::MAX));
        let k = keys(NaiveDate::MIN, NaiveDate::MIN, NaiveDate::MIN).unwrap();
        assert_eq!(k, vec![NaiveDate::MIN]);
    }
}
