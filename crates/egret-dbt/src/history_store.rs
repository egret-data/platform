//! `dbt.run_models` and `dbt.node_state` (P4.5): what every run did to every node, the newest
//! state of each node per environment, and the reads Health and Catalog are built from.
//!
//! **Every read joins `dbt.projects` on `workspace_id`** (workspace and project come from the
//! route): an id of another workspace is indistinguishable from a missing one (404). The write
//! side takes ids the runner already holds, never ids from a request.
//!
//! A day is a UTC day: the workspace has no time zone setting yet, so the DTOs say `UTC`.

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::*;
use egret_metastore::Db;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::run_results::{Kind, NodeResult};

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(Error::Internal(e.into()))
}

fn not_found(what: &str) -> ApiError<DbtHttpError> {
    ApiError::from(Error::NotFound(what.into()))
}

/// A finished run that kept its results: id, project, environment, release, end, results, manifest.
type KeptRun = (
    Uuid,
    Uuid,
    Uuid,
    Option<Uuid>,
    DateTime<Utc>,
    Vec<u8>,
    Option<Vec<u8>>,
);

/// How long the history is kept when nothing says otherwise (`dbt.history_retention_days`).
pub const DEFAULT_RETENTION_DAYS: i64 = 180;

/// The run a set of node results belongs to.
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub run_id: Uuid,
    pub project_id: Uuid,
    pub environment_id: Uuid,
    pub release_id: Option<Uuid>,
    /// Stands in for a node that carries no timing of its own.
    pub ended_at: DateTime<Utc>,
}

/// An environment, as the Health and Catalog pages see it.
#[derive(Debug, Clone)]
pub struct EnvScope {
    pub env: DbtEnvRef,
    pub release_id: Option<Uuid>,
}

pub fn day_start(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0).expect("midnight").and_utc()
}

#[derive(Clone)]
pub struct HistoryRepo {
    db: Db,
}

/// A row of the day's failures, before the DTO.
#[derive(Debug, FromRow)]
pub struct FailureRow {
    pub unique_id: String,
    pub name: String,
    pub resource_type: String,
    pub attached_node: Option<String>,
    pub rank: i32,
    pub n: i64,
    pub run_id: Uuid,
    pub release_id: Option<Uuid>,
    pub error_short: Option<String>,
    pub pipeline: Option<String>,
    pub failing_since_run_id: Option<Uuid>,
    pub failing_since_at: Option<DateTime<Utc>>,
    pub failing_since_release_id: Option<Uuid>,
    pub has_results: bool,
}

/// The newest state of a node in an environment, with how its last build went.
#[derive(Debug, Clone, FromRow)]
pub struct StateRow {
    pub unique_id: String,
    pub resource_type: String,
    pub attached_node: Option<String>,
    pub last_run_id: Uuid,
    pub last_status: String,
    pub last_finished_at: DateTime<Utc>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub failing_since_run_id: Option<Uuid>,
    pub failing_since_at: Option<DateTime<Utc>>,
    pub failing_since_release_id: Option<Uuid>,
    pub duration_s: Option<f64>,
    pub rows: Option<i64>,
}

/// One `run_models` row, as the history shows it.
#[derive(Debug, Clone, FromRow)]
pub struct HistoryRow {
    pub run_id: Uuid,
    pub unique_id: String,
    pub environment_id: Uuid,
    pub release_id: Option<Uuid>,
    pub name: String,
    pub resource_type: String,
    pub status: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: DateTime<Utc>,
    pub duration_s: Option<f64>,
    pub rows: Option<i64>,
    pub error_short: Option<String>,
    pub attached_node: Option<String>,
    pub column_name: Option<String>,
    pub test_type: Option<String>,
    pub severity: Option<String>,
    pub failures: Option<i64>,
    pub pipeline: Option<String>,
    pub partition_key: Option<String>,
}

const HISTORY_COLS: &str = "run_id, unique_id, environment_id, release_id, name, resource_type, \
    status, started_at, finished_at, duration_s, rows, error_short, attached_node, column_name, \
    test_type, severity, failures, pipeline, partition_key";

pub fn resource_type_of(s: &str) -> DbtResourceType {
    match s {
        "test" => DbtResourceType::Test,
        "seed" => DbtResourceType::Seed,
        "snapshot" => DbtResourceType::Snapshot,
        "source" => DbtResourceType::Source,
        _ => DbtResourceType::Model,
    }
}

pub fn model_status_of(s: &str) -> DbtModelRunStatus {
    match s {
        "error" => DbtModelRunStatus::Error,
        "skipped" => DbtModelRunStatus::Skipped,
        "warn" => DbtModelRunStatus::Warn,
        "pass" => DbtModelRunStatus::Pass,
        "fail" => DbtModelRunStatus::Fail,
        _ => DbtModelRunStatus::Success,
    }
}

impl HistoryRow {
    pub fn into_dto(self) -> DbtRunModel {
        DbtRunModel {
            unique_id: self.unique_id,
            name: self.name,
            resource_type: resource_type_of(&self.resource_type),
            status: model_status_of(&self.status),
            started_at: self.started_at,
            finished_at: Some(self.finished_at),
            duration_s: self.duration_s,
            rows: self.rows,
            error_short: self.error_short,
            run_id: self.run_id,
            environment_id: self.environment_id,
            release_id: self.release_id,
            attached_node: self.attached_node,
            column_name: self.column_name,
            failures: self.failures,
            pipeline: self.pipeline,
            partition_key: self.partition_key,
        }
    }
}

/// A node that built or passed: it clears a failure.
fn is_ok(status: &str) -> bool {
    matches!(status, "success" | "pass" | "warn")
}

fn is_failing(status: &str) -> bool {
    matches!(status, "error" | "fail")
}

impl HistoryRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    // ── Write side ──────────────────────────────────────────────────────────

    /// Store the nodes of one run and move each node's state. Idempotent: a run recorded twice
    /// leaves one row per node (the later write wins), and a node's state only moves forward in
    /// time. Returns how many nodes were stored.
    pub async fn record(&self, run: &RunInfo, nodes: &[NodeResult]) -> DbtResult<usize> {
        if nodes.is_empty() {
            return Ok(0);
        }
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        for n in nodes {
            self.put_node(&mut tx, run, n).await?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(nodes.len())
    }

    async fn put_node(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        run: &RunInfo,
        n: &NodeResult,
    ) -> DbtResult<()> {
        let finished = n.finished_at.unwrap_or(run.ended_at);
        sqlx::query(
            "INSERT INTO dbt.run_models (run_id, unique_id, project_id, environment_id, release_id, \
               name, resource_type, status, started_at, finished_at, duration_s, rows, error_short, \
               attached_node, column_name, test_type, severity, failures) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18) \
             ON CONFLICT (run_id, unique_id) DO UPDATE SET \
               name=EXCLUDED.name, resource_type=EXCLUDED.resource_type, status=EXCLUDED.status, \
               started_at=EXCLUDED.started_at, finished_at=EXCLUDED.finished_at, \
               duration_s=EXCLUDED.duration_s, rows=EXCLUDED.rows, error_short=EXCLUDED.error_short, \
               attached_node=EXCLUDED.attached_node, column_name=EXCLUDED.column_name, \
               test_type=EXCLUDED.test_type, severity=EXCLUDED.severity, failures=EXCLUDED.failures",
        )
        .bind(run.run_id)
        .bind(&n.unique_id)
        .bind(run.project_id)
        .bind(run.environment_id)
        .bind(run.release_id)
        .bind(&n.name)
        .bind(n.kind.as_str())
        .bind(n.status)
        .bind(n.started_at)
        .bind(finished)
        .bind(n.duration_s)
        .bind(n.rows)
        .bind(&n.error_short)
        .bind(&n.attached_node)
        .bind(&n.column_name)
        .bind(&n.test_type)
        .bind(n.severity)
        .bind(n.failures)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
        // A node dbt skipped says nothing about it: it keeps the state it had.
        if n.status == "skipped" {
            return Ok(());
        }
        let (ok, failing) = (is_ok(n.status), is_failing(n.status));
        sqlx::query(
            "INSERT INTO dbt.node_state (environment_id, project_id, unique_id, resource_type, \
               attached_node, last_run_id, last_status, last_release_id, last_finished_at, \
               last_success_at, failing_since_run_id, failing_since_at, failing_since_release_id) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9, \
               CASE WHEN $10 THEN $9 END, \
               CASE WHEN $11 THEN $6 END, CASE WHEN $11 THEN $9 END, CASE WHEN $11 THEN $8 END) \
             ON CONFLICT (environment_id, unique_id) DO UPDATE SET \
               resource_type=EXCLUDED.resource_type, attached_node=EXCLUDED.attached_node, \
               last_run_id=EXCLUDED.last_run_id, last_status=EXCLUDED.last_status, \
               last_release_id=EXCLUDED.last_release_id, last_finished_at=EXCLUDED.last_finished_at, \
               last_success_at=CASE WHEN $10 THEN EXCLUDED.last_finished_at \
                                    ELSE dbt.node_state.last_success_at END, \
               failing_since_run_id=CASE WHEN $10 THEN NULL \
                    WHEN dbt.node_state.failing_since_run_id IS NULL THEN EXCLUDED.failing_since_run_id \
                    ELSE dbt.node_state.failing_since_run_id END, \
               failing_since_at=CASE WHEN $10 THEN NULL \
                    WHEN dbt.node_state.failing_since_run_id IS NULL THEN EXCLUDED.failing_since_at \
                    ELSE dbt.node_state.failing_since_at END, \
               failing_since_release_id=CASE WHEN $10 THEN NULL \
                    WHEN dbt.node_state.failing_since_run_id IS NULL THEN EXCLUDED.failing_since_release_id \
                    ELSE dbt.node_state.failing_since_release_id END \
             WHERE dbt.node_state.last_finished_at <= EXCLUDED.last_finished_at",
        )
        .bind(run.environment_id)
        .bind(run.project_id)
        .bind(&n.unique_id)
        .bind(n.kind.as_str())
        .bind(&n.attached_node)
        .bind(run.run_id)
        .bind(n.status)
        .bind(run.release_id)
        .bind(finished)
        .bind(ok)
        .bind(failing)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Read the results of runs that finished in the last `days` days, have kept their
    /// `run_results.json` and are not in the history yet, oldest first, at most `limit` of them.
    /// Safe to run again and again: a run already recorded is not read, and one read twice stores
    /// the same rows. Returns how many runs were imported.
    pub async fn import_recent(&self, days: i64, limit: i64) -> DbtResult<usize> {
        let runs: Vec<KeptRun> =
            sqlx::query_as(
                "SELECT r.id, r.project_id, r.environment_id, r.release_id, r.finished_at, \
                        rr.content, (SELECT m.content FROM dbt.job_run_artifacts m \
                                      WHERE m.run_id = r.id AND m.name = 'manifest.json') \
                 FROM dbt.job_runs r \
                 JOIN dbt.job_run_artifacts rr ON rr.run_id = r.id AND rr.name = 'run_results.json' \
                 WHERE r.status IN ('success','error','timed_out') AND r.finished_at IS NOT NULL \
                   AND r.finished_at >= now() - make_interval(days => $1::int) \
                   AND NOT EXISTS (SELECT 1 FROM dbt.run_models x WHERE x.run_id = r.id) \
                 ORDER BY r.finished_at, r.id LIMIT $2",
            )
            .bind(days as i32)
            .bind(limit)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)?;
        let n = runs.len();
        for (run_id, project_id, environment_id, release_id, ended_at, results, manifest) in runs {
            let nodes = crate::run_results::parse(&results, manifest.as_deref());
            let info = RunInfo {
                run_id,
                project_id,
                environment_id,
                release_id,
                ended_at,
            };
            self.record(&info, &nodes).await?;
        }
        Ok(n)
    }

    /// Delete the history older than `days` days. `node_state` is the present, not history.
    pub async fn prune(&self, days: i64) -> DbtResult<u64> {
        let n = sqlx::query(
            "DELETE FROM dbt.run_models WHERE finished_at < now() - make_interval(days => $1::int)",
        )
        .bind(days as i32)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n)
    }

    // ── Scope ───────────────────────────────────────────────────────────────

    /// The environment `env` of the project (the production one when `None`), with its release.
    /// A project or an environment of another workspace is "not found".
    pub async fn env_scope(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Option<Uuid>,
    ) -> DbtResult<EnvScope> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.projects WHERE id = $1 AND workspace_id = $2)",
        )
        .bind(project)
        .bind(ws)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        if !exists {
            return Err(not_found("dbt project"));
        }
        let row: Option<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT e.id, e.name, e.deployment_type, e.release_id FROM dbt.environments e \
             WHERE e.project_id = $1 AND (($2::uuid IS NOT NULL AND e.id = $2) \
                OR ($2::uuid IS NULL AND e.deployment_type = 'production'))",
        )
        .bind(project)
        .bind(env)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let (id, name, kind, release_id) = row.ok_or_else(|| not_found("dbt environment"))?;
        Ok(EnvScope {
            env: DbtEnvRef {
                id,
                name,
                deployment_type: if kind == "production" {
                    DbtDeploymentType::Production
                } else {
                    DbtDeploymentType::Staging
                },
            },
            release_id,
        })
    }

    /// The projects of a workspace with the environment of `kind` each has.
    pub async fn envs_of_kind(
        &self,
        ws: Uuid,
        kind: &str,
    ) -> DbtResult<Vec<(Uuid, String, EnvScope)>> {
        let rows: Vec<(Uuid, String, Uuid, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT p.id, p.name, e.id, e.name, e.release_id FROM dbt.projects p \
             JOIN dbt.environments e ON e.project_id = p.id AND e.deployment_type = $2 \
             WHERE p.workspace_id = $1 ORDER BY p.name, p.id, e.name",
        )
        .bind(ws)
        .bind(kind)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(p, pname, e, ename, release_id)| {
                (
                    p,
                    pname,
                    EnvScope {
                        env: DbtEnvRef {
                            id: e,
                            name: ename,
                            deployment_type: if kind == "production" {
                                DbtDeploymentType::Production
                            } else {
                                DbtDeploymentType::Staging
                            },
                        },
                        release_id,
                    },
                )
            })
            .collect())
    }

    /// The manifest of a release of the project. `None` when the release has none yet.
    pub async fn manifest(
        &self,
        ws: Uuid,
        project: Uuid,
        release: Uuid,
    ) -> DbtResult<Option<Vec<u8>>> {
        sqlx::query_scalar(
            "SELECT m.content FROM dbt.release_manifests m \
             JOIN dbt.projects p ON p.id = m.project_id \
             WHERE p.workspace_id = $1 AND m.project_id = $2 AND m.release_id = $3",
        )
        .bind(ws)
        .bind(project)
        .bind(release)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether `release` is a release of the project (a `?release=` of another project is 404).
    pub async fn release_exists(&self, ws: Uuid, project: Uuid, release: Uuid) -> DbtResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2 AND r.id = $3)",
        )
        .bind(ws)
        .bind(project)
        .bind(release)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    // ── Health ──────────────────────────────────────────────────────────────

    /// `(runs, failed runs)` that finished in `[from, to)`.
    pub async fn run_counts(
        &self,
        project: Uuid,
        env: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> DbtResult<(i64, i64)> {
        sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE status IN ('error','timed_out')) \
             FROM dbt.job_runs WHERE project_id = $1 AND environment_id = $2 AND purpose <> 'freshness' \
               AND finished_at >= $3 AND finished_at < $4 AND status IN ('success','error','timed_out')",
        )
        .bind(project)
        .bind(env)
        .bind(from)
        .bind(to)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// `(models built, tests passed, tests failed, tests warned)` in `[from, to)`.
    pub async fn node_totals(
        &self,
        project: Uuid,
        env: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> DbtResult<(i64, i64, i64, i64)> {
        sqlx::query_as(
            "SELECT count(*) FILTER (WHERE resource_type <> 'test' AND status = 'success'), \
                    count(*) FILTER (WHERE resource_type = 'test' AND status = 'pass'), \
                    count(*) FILTER (WHERE resource_type = 'test' AND status IN ('fail','error')), \
                    count(*) FILTER (WHERE resource_type = 'test' AND status = 'warn') \
             FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 \
               AND finished_at >= $3 AND finished_at < $4",
        )
        .bind(project)
        .bind(env)
        .bind(from)
        .bind(to)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The failing nodes of `[from, to)`, one page, in the order build errors, test failures,
    /// test warnings, then by name. `after` is the keyset `(rank, name, unique_id)` of the last
    /// row of the previous page.
    pub async fn failures(
        &self,
        project: Uuid,
        env: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        after: Option<(i32, String, String)>,
        limit: i64,
    ) -> DbtResult<Vec<FailureRow>> {
        let (r, n, u) = match after {
            Some((r, n, u)) => (Some(r), Some(n), Some(u)),
            None => (None, None, None),
        };
        sqlx::query_as(
            "WITH f AS ( \
               SELECT unique_id, name, resource_type, attached_node, run_id, finished_at, \
                      error_short, release_id, pipeline, \
                      CASE WHEN resource_type = 'test' THEN CASE WHEN status = 'warn' THEN 3 ELSE 2 END \
                           ELSE 1 END AS rank \
               FROM dbt.run_models \
               WHERE project_id = $1 AND environment_id = $2 AND finished_at >= $3 AND finished_at < $4 \
                 AND ((resource_type <> 'test' AND status = 'error') \
                   OR (resource_type = 'test' AND status IN ('fail','error','warn')))), \
             g AS ( \
               SELECT DISTINCT ON (unique_id, rank) unique_id, name, resource_type, attached_node, \
                      rank, run_id, release_id, error_short, pipeline, \
                      count(*) OVER (PARTITION BY unique_id, rank) AS n \
               FROM f ORDER BY unique_id, rank, finished_at DESC) \
             SELECT g.unique_id, g.name, g.resource_type, g.attached_node, g.rank, g.n, g.run_id, \
                    g.release_id, g.error_short, g.pipeline, ns.failing_since_run_id, \
                    ns.failing_since_at, ns.failing_since_release_id, \
                    EXISTS (SELECT 1 FROM dbt.job_run_artifacts a \
                             WHERE a.run_id = g.run_id AND a.name = 'run_results.json') AS has_results \
             FROM g LEFT JOIN dbt.node_state ns \
               ON ns.environment_id = $2 AND ns.unique_id = g.unique_id \
             WHERE ($5::int IS NULL OR (g.rank, g.name, g.unique_id) > ($5, $6, $7)) \
             ORDER BY g.rank, g.name, g.unique_id LIMIT $8",
        )
        .bind(project)
        .bind(env)
        .bind(from)
        .bind(to)
        .bind(r)
        .bind(n)
        .bind(u)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// How many `(node, kind)` failures `[from, to)` holds.
    pub async fn failures_total(
        &self,
        project: Uuid,
        env: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> DbtResult<i64> {
        sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT DISTINCT unique_id, \
               CASE WHEN resource_type = 'test' THEN CASE WHEN status = 'warn' THEN 3 ELSE 2 END ELSE 1 END \
             FROM dbt.run_models \
             WHERE project_id = $1 AND environment_id = $2 AND finished_at >= $3 AND finished_at < $4 \
               AND ((resource_type <> 'test' AND status = 'error') \
                 OR (resource_type = 'test' AND status IN ('fail','error','warn')))) x",
        )
        .bind(project)
        .bind(env)
        .bind(from)
        .bind(to)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The slowest nodes of `[from, to)`: `(unique_id, name, longest build in seconds)`.
    pub async fn slowest(
        &self,
        project: Uuid,
        env: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        limit: i64,
    ) -> DbtResult<Vec<(String, String, f64)>> {
        sqlx::query_as(
            "SELECT unique_id, max(name), max(duration_s) AS d FROM dbt.run_models \
             WHERE project_id = $1 AND environment_id = $2 AND finished_at >= $3 AND finished_at < $4 \
               AND resource_type <> 'test' AND status = 'success' AND duration_s IS NOT NULL \
             GROUP BY unique_id ORDER BY d DESC, unique_id LIMIT $5",
        )
        .bind(project)
        .bind(env)
        .bind(from)
        .bind(to)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Per node, the median build time in the `days` days before `before`.
    pub async fn medians(
        &self,
        project: Uuid,
        env: Uuid,
        ids: &[String],
        before: DateTime<Utc>,
        days: i64,
    ) -> DbtResult<HashMap<String, f64>> {
        let rows: Vec<(String, Option<f64>)> = sqlx::query_as(
            "SELECT unique_id, percentile_cont(0.5) WITHIN GROUP (ORDER BY duration_s) \
             FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 \
               AND unique_id = ANY($3) AND status = 'success' AND duration_s IS NOT NULL \
               AND finished_at >= $4 - make_interval(days => $5::int) AND finished_at < $4 \
             GROUP BY unique_id",
        )
        .bind(project)
        .bind(env)
        .bind(ids)
        .bind(before)
        .bind(days as i32)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter_map(|(k, v)| Some((k, v?)))
            .collect())
    }

    /// Per node, the average build time of each of the `days` days ending with `last` (oldest
    /// first); `None` for a day without a successful build.
    pub async fn daily_durations(
        &self,
        project: Uuid,
        env: Uuid,
        ids: &[String],
        last: NaiveDate,
        days: i64,
    ) -> DbtResult<HashMap<String, Vec<Option<f64>>>> {
        let first = last - Duration::days(days - 1);
        let rows: Vec<(String, NaiveDate, Option<f64>)> = sqlx::query_as(
            "SELECT unique_id, (finished_at AT TIME ZONE 'UTC')::date, avg(duration_s) \
             FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 \
               AND unique_id = ANY($3) AND status = 'success' AND duration_s IS NOT NULL \
               AND finished_at >= $4 AND finished_at < $5 \
             GROUP BY 1, 2",
        )
        .bind(project)
        .bind(env)
        .bind(ids)
        .bind(day_start(first))
        .bind(day_start(last + Duration::days(1)))
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut out: HashMap<String, Vec<Option<f64>>> = ids
            .iter()
            .map(|i| (i.clone(), vec![None; days as usize]))
            .collect();
        for (id, day, avg) in rows {
            let idx = (day - first).num_days();
            if let Some(slot) = out
                .get_mut(&id)
                .and_then(|v| usize::try_from(idx).ok().and_then(|i| v.get_mut(i)))
            {
                *slot = avg;
            }
        }
        Ok(out)
    }

    /// Per environment: the build time of each day in `[from, to)` (days with a build only).
    pub async fn daily_build_time(
        &self,
        envs: &[Uuid],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> DbtResult<Vec<(NaiveDate, f64)>> {
        sqlx::query_as(
            "SELECT (finished_at AT TIME ZONE 'UTC')::date AS d, sum(duration_s) \
             FROM dbt.run_models WHERE environment_id = ANY($1) AND resource_type <> 'test' \
               AND status = 'success' AND duration_s IS NOT NULL \
               AND finished_at >= $2 AND finished_at < $3 GROUP BY 1 ORDER BY 1",
        )
        .bind(envs)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// For a set of environments in `[from, to)`: `(tests whose latest result failed, warned,
    /// tests that ran, nodes whose latest build errored)`.
    pub async fn day_status(
        &self,
        envs: &[Uuid],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> DbtResult<Vec<(Uuid, i64, i64, i64, i64)>> {
        sqlx::query_as(
            "SELECT environment_id, \
                    count(*) FILTER (WHERE resource_type = 'test' AND status IN ('fail','error')), \
                    count(*) FILTER (WHERE resource_type = 'test' AND status = 'warn'), \
                    count(*) FILTER (WHERE resource_type = 'test'), \
                    count(*) FILTER (WHERE resource_type <> 'test' AND status = 'error') \
             FROM (SELECT DISTINCT ON (environment_id, unique_id) environment_id, resource_type, status \
                   FROM dbt.run_models WHERE environment_id = ANY($1) \
                     AND finished_at >= $2 AND finished_at < $3 \
                   ORDER BY environment_id, unique_id, finished_at DESC) l \
             GROUP BY environment_id",
        )
        .bind(envs)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// For a set of environments: `(jobs that are enabled, those whose latest finished run failed)`
    /// per environment. Pipelines (P4.4) count here once their runs carry a pipeline name.
    pub async fn job_status(&self, envs: &[Uuid]) -> DbtResult<Vec<(Uuid, i64, i64)>> {
        sqlx::query_as(
            "SELECT j.environment_id, count(*), \
                    count(*) FILTER (WHERE r.status IN ('error','timed_out')) \
             FROM dbt.jobs j LEFT JOIN LATERAL ( \
                SELECT status FROM dbt.job_runs r WHERE r.job_id = j.id \
                  AND r.status IN ('success','error','timed_out') \
                ORDER BY r.finished_at DESC LIMIT 1) r ON true \
             WHERE j.environment_id = ANY($1) AND j.enabled GROUP BY j.environment_id",
        )
        .bind(envs)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    // ── Catalog ─────────────────────────────────────────────────────────────

    /// The state of every node of an environment, with the duration and rows of its last build.
    pub async fn states(&self, project: Uuid, env: Uuid) -> DbtResult<Vec<StateRow>> {
        sqlx::query_as(
            "SELECT s.unique_id, s.resource_type, s.attached_node, s.last_run_id, s.last_status, \
                    s.last_finished_at, s.last_success_at, s.failing_since_run_id, s.failing_since_at, \
                    s.failing_since_release_id, m.duration_s, m.rows \
             FROM dbt.node_state s LEFT JOIN dbt.run_models m \
               ON m.run_id = s.last_run_id AND m.unique_id = s.unique_id \
             WHERE s.project_id = $1 AND s.environment_id = $2",
        )
        .bind(project)
        .bind(env)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The newest rows of one node in an environment, newest first, keyset on
    /// `(finished_at, run_id)`.
    pub async fn node_runs(
        &self,
        project: Uuid,
        env: Uuid,
        node: &str,
        since: DateTime<Utc>,
        after: Option<(DateTime<Utc>, Uuid)>,
        limit: i64,
    ) -> DbtResult<Vec<HistoryRow>> {
        let (at, id) = match after {
            Some((a, i)) => (Some(a), Some(i)),
            None => (None, None),
        };
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {HISTORY_COLS} FROM dbt.run_models \
             WHERE project_id = $1 AND environment_id = $2 AND unique_id = $3 AND finished_at >= $4 \
               AND ($5::timestamptz IS NULL OR (finished_at, run_id) < ($5, $6)) \
             ORDER BY finished_at DESC, run_id DESC LIMIT $7"
        )))
        .bind(project)
        .bind(env)
        .bind(node)
        .bind(since)
        .bind(at)
        .bind(id)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether the node has any history in the environment (it may no longer be in the release).
    pub async fn node_known(&self, project: Uuid, env: Uuid, node: &str) -> DbtResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.node_state WHERE project_id = $1 AND environment_id = $2 \
                              AND unique_id = $3) \
                 OR EXISTS (SELECT 1 FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 \
                              AND unique_id = $3)",
        )
        .bind(project)
        .bind(env)
        .bind(node)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The newest row of a node, for what the manifest cannot say (its name and type once it has
    /// left the release).
    pub async fn latest_row(
        &self,
        project: Uuid,
        env: Uuid,
        node: &str,
    ) -> DbtResult<Option<HistoryRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {HISTORY_COLS} FROM dbt.run_models \
             WHERE project_id = $1 AND environment_id = $2 AND unique_id = $3 \
             ORDER BY finished_at DESC, run_id DESC LIMIT 1"
        )))
        .bind(project)
        .bind(env)
        .bind(node)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Per day, for the Cost chart: `(day, runs, failed, average build time, rows of the last)`.
    pub async fn node_points(
        &self,
        project: Uuid,
        env: Uuid,
        node: &str,
        since: DateTime<Utc>,
    ) -> DbtResult<Vec<(NaiveDate, i64, i64, Option<f64>, Option<i64>)>> {
        sqlx::query_as(
            "SELECT (finished_at AT TIME ZONE 'UTC')::date AS d, count(*), \
                    count(*) FILTER (WHERE status IN ('error','fail')), \
                    avg(duration_s) FILTER (WHERE status IN ('success','pass','warn')), \
                    (array_agg(rows ORDER BY finished_at DESC) FILTER (WHERE rows IS NOT NULL))[1] \
             FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 AND unique_id = $3 \
               AND finished_at >= $4 GROUP BY 1 ORDER BY 1",
        )
        .bind(project)
        .bind(env)
        .bind(node)
        .bind(since)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The releases a node was built under in the window, with the first time it was.
    pub async fn node_releases(
        &self,
        project: Uuid,
        env: Uuid,
        node: &str,
        since: DateTime<Utc>,
    ) -> DbtResult<Vec<(Uuid, DateTime<Utc>)>> {
        sqlx::query_as(
            "SELECT release_id, min(finished_at) AS at FROM dbt.run_models \
             WHERE project_id = $1 AND environment_id = $2 AND unique_id = $3 AND finished_at >= $4 \
               AND release_id IS NOT NULL GROUP BY release_id ORDER BY at",
        )
        .bind(project)
        .bind(env)
        .bind(node)
        .bind(since)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The last 7 days of a node: `(runs, successful, median build time, rows of the last)`.
    pub async fn node_week(
        &self,
        project: Uuid,
        env: Uuid,
        node: &str,
        since: DateTime<Utc>,
    ) -> DbtResult<(i64, i64, Option<f64>, Option<i64>)> {
        sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE status IN ('success','pass','warn')), \
                    percentile_cont(0.5) WITHIN GROUP (ORDER BY duration_s) \
                       FILTER (WHERE status = 'success' AND duration_s IS NOT NULL), \
                    (array_agg(rows ORDER BY finished_at DESC) FILTER (WHERE rows IS NOT NULL))[1] \
             FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 AND unique_id = $3 \
               AND finished_at >= $4 AND status <> 'skipped'",
        )
        .bind(project)
        .bind(env)
        .bind(node)
        .bind(since)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The tests attached to a node that have ever run: their newest row and, per test, the last
    /// `per_test` results since `since` (newest first) with whether the run kept its manifest.
    pub async fn tests_of(
        &self,
        project: Uuid,
        env: Uuid,
        node: &str,
        since: DateTime<Utc>,
        per_test: i64,
    ) -> DbtResult<Vec<(HistoryRow, bool)>> {
        let rows: Vec<HistoryRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {HISTORY_COLS} FROM ( \
               SELECT {HISTORY_COLS}, row_number() OVER (PARTITION BY unique_id \
                                                         ORDER BY finished_at DESC, run_id DESC) AS rn \
               FROM dbt.run_models WHERE project_id = $1 AND environment_id = $2 \
                 AND attached_node = $3 AND resource_type = 'test' AND finished_at >= $4) t \
             WHERE rn <= $5 ORDER BY unique_id, finished_at DESC, run_id DESC"
        )))
        .bind(project)
        .bind(env)
        .bind(node)
        .bind(since)
        .bind(per_test)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let runs: Vec<Uuid> = rows.iter().map(|r| r.run_id).collect();
        let kept: Vec<Uuid> = sqlx::query_scalar(
            "SELECT run_id FROM dbt.job_run_artifacts WHERE run_id = ANY($1) AND name = 'manifest.json'",
        )
        .bind(&runs)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let has = kept.contains(&r.run_id);
                (r, has)
            })
            .collect())
    }

    /// Whether the environment has any result for `kind` of node (used to say `not_run`).
    pub fn kind_of(s: &str) -> Option<Kind> {
        match s {
            "model" => Some(Kind::Model),
            "test" => Some(Kind::Test),
            "seed" => Some(Kind::Seed),
            "snapshot" => Some(Kind::Snapshot),
            _ => None,
        }
    }
}
