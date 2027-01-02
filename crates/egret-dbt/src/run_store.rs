//! `dbt.job_runs`, `dbt.job_run_steps`, `dbt.job_run_step_logs` and `dbt.job_run_artifacts`.
//! **Every statement joins `dbt.projects` on `workspace_id`** (the workspace and project come
//! from the route, never from the body): a run id of another workspace is indistinguishable
//! from a missing one (404), for the run, its logs and its artifacts alike.

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::{Error, Result};
use egret_dbt_api::*;

use crate::error::{DbtHttpError, DbtResult};
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

/// How [`RunRepo::engine_bind`] came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// The run is `running`, driven by this execution.
    Yes,
    /// The run ended before it was bound (a cancel): nothing to run.
    Ended,
    /// No such run here, or another execution drives it.
    No,
}

#[derive(Clone)]
pub struct RunRepo {
    db: Db,
    /// Reads the secrets an environment's `secret_env` names, when a run is planned.
    secrets: Option<egret_secrets::WorkspaceSecretStore>,
}

/// The values of an environment's `secret_env`, by variable name. Never printed, serialized or
/// stored: `Debug` shows the names only.
#[derive(Clone, Default)]
pub struct SecretValues(std::collections::BTreeMap<String, String>);

impl SecretValues {
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }
    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.0.values()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

impl From<std::collections::BTreeMap<String, String>> for SecretValues {
    fn from(m: std::collections::BTreeMap<String, String>) -> Self {
        Self(m)
    }
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

pub fn status_str(s: DbtRunStatus) -> &'static str {
    match s {
        // `waiting` is a read value; the column holds `queued` (a filter adds the wait join).
        DbtRunStatus::Queued | DbtRunStatus::Waiting => "queued",
        DbtRunStatus::Running => "running",
        DbtRunStatus::Success => "success",
        DbtRunStatus::Error => "error",
        DbtRunStatus::Cancelled => "cancelled",
        DbtRunStatus::TimedOut => "timed_out",
    }
}

pub(crate) fn parse_status(s: &str) -> DbtRunStatus {
    match s {
        "running" => DbtRunStatus::Running,
        "waiting" => DbtRunStatus::Waiting,
        "success" => DbtRunStatus::Success,
        "error" => DbtRunStatus::Error,
        "cancelled" => DbtRunStatus::Cancelled,
        "timed_out" => DbtRunStatus::TimedOut,
        _ => DbtRunStatus::Queued,
    }
}

/// A step's stored status. An unknown value reads as `queued`, like a run's.
pub(crate) fn parse_step_status(s: &str) -> egret_dbt_api::DbtRunStepStatus {
    egret_dbt_api::DbtRunStepStatus::from_name(s).unwrap_or(egret_dbt_api::DbtRunStepStatus::Queued)
}

pub fn is_final(s: DbtRunStatus) -> bool {
    !matches!(
        s,
        DbtRunStatus::Queued | DbtRunStatus::Waiting | DbtRunStatus::Running
    )
}

/// Who started a run.
#[derive(Debug, Clone, Copy)]
pub enum Trigger {
    User(Uuid),
    Schedule,
    Api,
}

impl Trigger {
    fn parts(self) -> (&'static str, Option<Uuid>) {
        match self {
            Trigger::User(u) => ("user", Some(u)),
            Trigger::Schedule => ("schedule", None),
            Trigger::Api => ("api", None),
        }
    }
}

/// What [`RunRepo::claim_run`] did with a queued run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    Taken,
    Refused,
    No,
}

/// What `create` decided.
pub enum Created {
    Run(Uuid),
    /// `on_overlap: skip` and the job already has an active run.
    Overlap,
    /// As [`Created::Overlap`], for a run its schedule asked for: nobody is waiting on an
    /// answer, so the skip is recorded as a finished run (`overlap_skipped`), kept in history.
    Skipped(Uuid),
}

/// A queued run with what the runner needs to start it. Names, never secrets.
#[derive(Debug, Clone, FromRow)]
pub struct RunPlanRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub workspace_id: Uuid,
    /// `None` for a pipeline run or a freshness check (see `freshness`).
    pub job_id: Option<Uuid>,
    /// A freshness check: `job_id` is `None` and it is not a pipeline run.
    pub freshness: bool,
    pub environment_id: Uuid,
    pub git_ref: Option<String>,
    /// The release the environment ran when the run was created, and its commit.
    pub release_id: Option<Uuid>,
    pub pinned_sha: Option<String>,
    pub steps: Vec<String>,
    pub timeout_s: i32,
    /// A write-audit-publish build copies history tables before it builds; that copy has its own
    /// limit. Zero for a run that copies nothing.
    #[sqlx(default)]
    pub copy_timeout_s: i32,
    pub generate_docs: bool,
    pub env_git_ref: Option<String>,
    pub target_catalog: String,
    pub target_schema: String,
    pub dbt_version: String,
    pub env_vars: serde_json::Value,
    /// `secret_env` as stored: variable name to secret name (read into `secret_values`).
    pub secret_env: serde_json::Value,
    /// The values of `secret_env`, for the executor only (`DBT_ENV_SECRET_<NAME>`).
    #[sqlx(skip)]
    pub secret_values: SecretValues,
    pub run_as_principal: String,
    pub engine_database_id: Uuid,
    pub repo_url: String,
    pub default_branch: String,
    pub subdirectory: String,
    /// What the job defers to (at most one is set).
    pub defer_environment_id: Option<Uuid>,
    pub defer_job_id: Option<Uuid>,
}

/// Which run an environment's state comes from.
#[derive(Debug, Clone, FromRow)]
pub struct StateRow {
    pub run_id: Uuid,
    pub at: DateTime<Utc>,
    pub git_sha: Option<String>,
    pub size: i64,
}

/// What a job that may defer finds.
#[derive(Debug)]
pub enum Deferral {
    /// The job does not defer.
    None,
    /// It defers and there is no state: the run must fail, never run bare.
    Missing,
    /// The manifest to stage.
    State(Vec<u8>),
}

#[derive(FromRow)]
struct RunRow {
    id: Uuid,
    job_id: Option<Uuid>,
    purpose: String,
    environment_id: Uuid,
    status: String,
    git_sha: Option<String>,
    release_id: Option<Uuid>,
    triggered_kind: String,
    triggered_user: Option<Uuid>,
    queued_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    error: Option<String>,
    overlap_skipped: bool,
    pipeline_name: Option<String>,
    partition_key: Option<String>,
    backfill_id: Option<Uuid>,
    retry_of: Option<Uuid>,
    vars: Option<serde_json::Value>,
    full_refresh: bool,
}

macro_rules! run_select {
    () => {
        "SELECT r.id, r.job_id, r.purpose, r.environment_id, r.status, r.git_sha, r.release_id, r.triggered_kind, \
         r.triggered_user, r.queued_at, r.started_at, r.finished_at, r.error, r.overlap_skipped, \
         r.pipeline_name, r.partition_key, r.backfill_id, r.retry_of, r.vars, r.full_refresh \
         FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id "
    };
}

/// Filters of `GET /runs`.
#[derive(Debug, Default, Clone)]
pub struct RunFilter {
    pub job: Option<Uuid>,
    pub environment: Option<Uuid>,
    pub status: Vec<DbtRunStatus>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}

fn encode_cursor(at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}.{}", at.timestamp_micros(), id)
}

fn decode_cursor(c: &str) -> Result<(DateTime<Utc>, Uuid)> {
    let bad = || Error::InvalidInput("invalid cursor".into());
    let (a, b) = c.split_once('.').ok_or_else(bad)?;
    let micros: i64 = a.parse().map_err(|_| bad())?;
    let at = DateTime::from_timestamp_micros(micros).ok_or_else(bad)?;
    Ok((at, b.parse().map_err(|_| bad())?))
}

impl RunRepo {
    /// The history of what runs did to nodes, on the same database.
    pub fn history(&self) -> crate::history_store::HistoryRepo {
        crate::history_store::HistoryRepo::new(self.db.clone())
    }

    /// What `sources.json` said about each source, and the lateness alerts.
    pub fn freshness(&self) -> crate::freshness::FreshnessRepo {
        crate::freshness::FreshnessRepo::new(self.db.clone())
    }

    pub fn db(&self) -> Db {
        self.db.clone()
    }

    pub fn new(db: Db) -> Self {
        Self { db, secrets: None }
    }

    /// Lets runs read their environment's `secret_env`. Without it a run that names secrets
    /// fails to start rather than run without them.
    pub fn with_secrets(mut self, secrets: egret_secrets::WorkspaceSecretStore) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// Insert a queued run unless `on_overlap` is `skip` and the job has an active one. The job
    /// row is locked for the check, so two clicks at once give one run and one `Overlap`.
    pub async fn create(
        &self,
        ws: Uuid,
        project: Uuid,
        job: Uuid,
        by: Trigger,
        git_ref: Option<&str>,
        steps_override: Option<&[String]>,
    ) -> DbtResult<Created> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let row: Option<(Uuid, Vec<String>, String, bool, bool)> = sqlx::query_as(
            "SELECT j.environment_id, j.steps, j.on_overlap, j.generate_docs, \
                    COALESCE((e.wap->>'enabled')::boolean, false) \
               FROM dbt.jobs j \
               JOIN dbt.projects p ON p.id = j.project_id \
               JOIN dbt.environments e ON e.id = j.environment_id \
              WHERE j.id = $1 AND j.project_id = $2 AND p.workspace_id = $3 FOR UPDATE OF j",
        )
        .bind(job)
        .bind(project)
        .bind(ws)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some((env, steps, on_overlap, generate_docs, wap_on)) = row else {
            return Err(Error::NotFound("dbt job".into()).into());
        };
        let used_steps = steps_override.unwrap_or(&steps);
        // A scheduled fire is recorded and refused when it is claimed, so the run is there to
        // read as failed and the job's failure targets are told.
        if wap_on && !matches!(by, Trigger::Schedule) && crate::wap::steps_build_models(used_steps)
        {
            return Err(ApiError::Domain(DbtHttpError::WapBuildRefused));
        }
        if on_overlap == "skip" {
            let active: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM dbt.job_runs WHERE job_id = $1 \
                 AND status IN ('queued','running'))",
            )
            .bind(job)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            if active {
                if !matches!(by, Trigger::Schedule) {
                    return Ok(Created::Overlap);
                }
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, \
                     triggered_kind, finished_at, error, overlap_skipped) \
                     VALUES ($1,$2,$3,'cancelled','schedule', now(), 'job_overlap_skipped', true) \
                     RETURNING id",
                )
                .bind(project)
                .bind(job)
                .bind(env)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
                tx.commit().await.map_err(internal)?;
                return Ok(Created::Skipped(id));
            }
        }
        let (kind, user) = by.parts();
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, git_ref, steps_override, \
             triggered_kind, triggered_user, release_id, git_sha) \
             SELECT $1,$2,$3,$4,$5,$6,$7, e.release_id, \
               (SELECT r.sha FROM dbt.releases r WHERE r.id = e.release_id) \
             FROM dbt.environments e WHERE e.id = $3 RETURNING id",
        )
        .bind(project)
        .bind(job)
        .bind(env)
        .bind(git_ref)
        .bind(steps_override)
        .bind(kind)
        .bind(user)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let mut used: Vec<String> = used_steps.to_vec();
        if generate_docs {
            used.push(crate::job_runner::DOCS_STEP.to_string());
        }
        for (i, c) in used.iter().enumerate() {
            sqlx::query("INSERT INTO dbt.job_run_steps (run_id, idx, command) VALUES ($1,$2,$3)")
                .bind(id)
                .bind(i as i32)
                .bind(c)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(Created::Run(id))
    }

    /// Queue a source-freshness check of `env`: a run of its own kind that belongs to no job
    /// (`job_id` NULL). `None`: one is already queued or running (the unique index), so two
    /// clicks at once give one run.
    pub async fn create_freshness(
        &self,
        project: Uuid,
        env: Uuid,
        user: Uuid,
        step: &str,
    ) -> Result<Option<Uuid>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, steps_override, \
             triggered_kind, triggered_user, release_id, git_sha, purpose) \
             SELECT $1, NULL, $2, ARRAY[$4::text], 'user', $3, e.release_id, \
               (SELECT r.sha FROM dbt.releases r WHERE r.id = e.release_id), 'freshness' \
             FROM dbt.environments e WHERE e.id = $2 AND e.project_id = $1 \
             ON CONFLICT (environment_id) WHERE purpose = 'freshness' \
               AND status IN ('queued','running') DO NOTHING \
             RETURNING id",
        )
        .bind(project)
        .bind(env)
        .bind(user)
        .bind(step)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some(id) = id else { return Ok(None) };
        sqlx::query("INSERT INTO dbt.job_run_steps (run_id, idx, command) VALUES ($1,0,$2)")
            .bind(id)
            .bind(step)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Some(id))
    }

    /// Delete finished freshness checks of `env` beyond the newest `keep`.
    pub async fn retain_freshness(&self, env: Uuid, keep: i64) -> Result<u64> {
        let n = sqlx::query(
            "DELETE FROM dbt.job_runs WHERE id IN (SELECT id FROM dbt.job_runs \
             WHERE environment_id = $1 AND purpose = 'freshness' \
             AND status NOT IN ('queued','running') ORDER BY queued_at DESC, id DESC OFFSET $2)",
        )
        .bind(env)
        .bind(keep)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n)
    }

    async fn dto(&self, r: RunRow) -> Result<DbtRunDto> {
        let mut d = self.dto_inner(r).await?;
        // A queued (or engine-driven running) run with a stored reason is `waiting` (#1139).
        if matches!(d.status, DbtRunStatus::Queued | DbtRunStatus::Running) {
            let why = crate::pool_store::PoolRepo::new(self.db.clone())
                .waits(&[d.id])
                .await?
                .remove(&d.id);
            if why.is_some() {
                d.status = DbtRunStatus::Waiting;
                d.waiting = why;
            }
        }
        Ok(d)
    }

    async fn dto_inner(&self, r: RunRow) -> Result<DbtRunDto> {
        type StepRow = (
            i32,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            i32,
            Option<serde_json::Value>,
        );
        let steps: Vec<StepRow> = sqlx::query_as(
            "SELECT idx, command, status, step_id, step_type, label, attempt, params \
                 FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx",
        )
        .bind(r.id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let arts: Vec<(String, i64)> = sqlx::query_as(
            "SELECT name, size FROM dbt.job_run_artifacts WHERE run_id = $1 ORDER BY name",
        )
        .bind(r.id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let kind = match r.triggered_kind.as_str() {
            "schedule" => DbtTriggerKind::Schedule,
            "api" => DbtTriggerKind::Api,
            "asset" => DbtTriggerKind::Asset,
            "backfill" => DbtTriggerKind::Backfill,
            "webhook" => DbtTriggerKind::Webhook,
            _ => DbtTriggerKind::User,
        };
        // Pipeline and freshness runs belong to an environment of their own; a job run names it
        // through its job.
        let env: Option<DbtEnvRef> = if r.pipeline_name.is_some() || r.purpose == "freshness" {
            sqlx::query_as::<_, (Uuid, String, String)>(
                "SELECT id, name, deployment_type FROM dbt.environments WHERE id = $1",
            )
            .bind(r.environment_id)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)?
            .map(|(id, name, kind)| DbtEnvRef {
                id,
                name,
                deployment_type: if kind == "production" {
                    DbtDeploymentType::Production
                } else {
                    DbtDeploymentType::Staging
                },
            })
        } else {
            None
        };
        let mut step_dtos = Vec::with_capacity(steps.len());
        for (index, command, status, step_id, step_type, label, attempts, params) in steps {
            let condition_status = if step_type.as_deref() == Some("wait_asset") {
                if let Some(params) = params.as_ref() {
                    match crate::pipeline_spec::params_condition(params) {
                        Some(cond) => {
                            let wanted = crate::pipeline_spec::leaves(&cond);
                            let satisfied = crate::pipeline_assets::satisfied_leaves(
                                &self.db,
                                r.environment_id,
                                crate::pipeline_assets::wait_partition(params),
                                &wanted,
                            )
                            .await?;
                            Some(egret_dbt_api::DbtConditionStatus {
                                satisfied: satisfied.iter().cloned().collect(),
                                missing: wanted
                                    .iter()
                                    .filter(|l| !satisfied.contains(*l))
                                    .cloned()
                                    .collect(),
                            })
                        }
                        None => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };
            step_dtos.push(DbtRunStepDto {
                index,
                command,
                status: parse_step_status(&status),
                invocation_id: None,
                step_id,
                kind: step_type
                    .as_deref()
                    .and_then(egret_dbt_api::DbtStepType::from_name)
                    .map(egret_dbt_api::DbtStepType::kind),
                step_type,
                label,
                attempts,
                condition_status,
            });
        }
        Ok(DbtRunDto {
            id: r.id,
            job_id: r.job_id,
            environment_id: r.environment_id,
            status: parse_status(&r.status),
            git_sha: r.git_sha,
            release_id: r.release_id,
            triggered_by: DbtTriggeredBy {
                kind,
                user: r.triggered_user,
            },
            queued_at: r.queued_at,
            started_at: r.started_at,
            finished_at: r.finished_at,
            error: r.error,
            overlap_skipped: r.overlap_skipped,
            steps: step_dtos,
            artifacts: arts
                .into_iter()
                .map(|(name, size)| DbtRunArtifactDto { name, size })
                .collect(),
            kind: if r.pipeline_name.is_some() {
                DbtRunKind::Pipeline
            } else if r.purpose == "freshness" {
                DbtRunKind::Freshness
            } else {
                DbtRunKind::Job
            },
            inputs: r.pipeline_name.as_ref().map(|_| DbtRunInputs {
                vars: r.vars.clone().unwrap_or(serde_json::json!({})),
                full_refresh: r.full_refresh,
                partition: r.partition_key.clone(),
            }),
            pipeline: r.pipeline_name,
            partition: r.partition_key,
            backfill_id: r.backfill_id,
            retry_of: r.retry_of,
            env,
            waiting: None,
            models: None,
            trigger: None,
            run_as: None,
            failing_since: None,
            failed: None,
            rerun: None,
        })
    }

    pub async fn get(&self, ws: Uuid, project: Uuid, run: Uuid) -> Result<DbtRunDto> {
        let r: Option<RunRow> = sqlx::query_as(concat!(
            run_select!(),
            "WHERE r.id = $1 AND r.project_id = $2 AND p.workspace_id = $3"
        ))
        .bind(run)
        .bind(project)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        match r {
            Some(r) => self.dto(r).await,
            None => Err(Error::NotFound("dbt run".into())),
        }
    }

    pub async fn list(
        &self,
        ws: Uuid,
        project: Uuid,
        f: &RunFilter,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<DbtRunPage> {
        let limit = limit.clamp(1, 100) as i64;
        let cur = cursor.map(decode_cursor).transpose()?;
        let statuses: Vec<String> = f
            .status
            .iter()
            .map(|s| status_str(*s).to_string())
            .collect();
        let rows: Vec<RunRow> = sqlx::query_as(concat!(
            run_select!(),
            "WHERE r.project_id = $1 AND p.workspace_id = $2 \
             AND ($3::uuid IS NULL OR r.job_id = $3) \
             AND ($4::uuid IS NULL OR r.environment_id = $4) \
             AND (cardinality($5::text[]) = 0 OR r.status = ANY($5)) \
             AND ($6::timestamptz IS NULL OR r.queued_at >= $6) \
             AND ($7::timestamptz IS NULL OR r.queued_at < $7) \
             AND ($8::timestamptz IS NULL OR (r.queued_at, r.id) < ($8, $9)) \
             ORDER BY r.queued_at DESC, r.id DESC LIMIT $10"
        ))
        .bind(project)
        .bind(ws)
        .bind(f.job)
        .bind(f.environment)
        .bind(&statuses)
        .bind(f.since)
        .bind(f.until)
        .bind(cur.map(|c| c.0))
        .bind(cur.map(|c| c.1).unwrap_or_else(Uuid::nil))
        .bind(limit + 1)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let more = rows.len() as i64 > limit;
        let mut items = Vec::new();
        for r in rows.into_iter().take(limit as usize) {
            items.push(self.dto(r).await?);
        }
        let next_cursor = if more {
            items.last().map(|d| encode_cursor(d.queued_at, d.id))
        } else {
            None
        };
        Ok(DbtRunPage { items, next_cursor })
    }

    /// Queued runs, oldest first; of one workspace when `ws` is given.
    /// Queued runs that may start now, oldest first: a workspace never has more than `cap` runs
    /// running, so the rest wait `queued` until one ends. Other workspaces are not held back.
    pub async fn queued(&self, limit: i64, ws: Option<Uuid>, cap: i64) -> Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT q.id FROM ( \
               SELECT r.id, r.queued_at, p.workspace_id, \
                      row_number() OVER (PARTITION BY p.workspace_id ORDER BY r.queued_at, r.id) AS rn \
                 FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
                WHERE r.status = 'queued' AND r.executor = 'jobrunner' \
                    AND ($2::uuid IS NULL OR p.workspace_id = $2) \
                    AND NOT EXISTS (SELECT 1 FROM dbt.run_waits w JOIN dbt.pools pl ON pl.id = w.pool_id \
                         WHERE w.run_id = r.id AND (SELECT count(*) FROM dbt.job_runs h \
                              JOIN dbt.environments he ON he.id = h.environment_id \
                             WHERE h.pool_id = pl.id AND h.status = 'running' \
                               AND he.deployment_type = w.deployment_type) \
                            >= CASE w.deployment_type WHEN 'production' THEN pl.slots_production \
                                    ELSE pl.slots_staging END)) q \
             WHERE q.rn <= $3 - (SELECT count(*) FROM dbt.job_runs rr \
                                   JOIN dbt.projects pp ON pp.id = rr.project_id \
                                  WHERE rr.status = 'running' AND pp.workspace_id = q.workspace_id) \
             ORDER BY q.queued_at, q.id LIMIT $1",
        )
        .bind(limit)
        .bind(ws)
        .bind(cap)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The project of an enabled job of `ws`; `None` when the job is gone, of another workspace or
    /// switched off.
    pub async fn runnable_job(&self, ws: Uuid, job: Uuid) -> Result<Option<Uuid>> {
        sqlx::query_scalar(
            "SELECT j.project_id FROM dbt.jobs j JOIN dbt.projects p ON p.id = j.project_id \
             WHERE j.id = $1 AND p.workspace_id = $2 AND j.enabled \
               AND NOT EXISTS (SELECT 1 FROM dbt.environments e \
                    JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id \
                     AND rp.project_id = e.project_id AND rp.name = j.name AND rp.errors = '[]'::jsonb \
                   WHERE e.id = j.environment_id)",
        )
        .bind(job)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether `execution` is an execution of the hidden flow of `job` in this workspace:
    /// `egret.dbt` / `job-<job>`, managed by dbt. The workflow engine owns the tables; this is
    /// the one read of them dbt makes, to know who is asking for a run.
    pub async fn is_job_flow_execution(
        &self,
        ws: Uuid,
        job: Uuid,
        execution: Uuid,
    ) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM workflow.executions e \
               JOIN workflow.flows f ON f.id = e.flow_id AND f.workspace_id = e.workspace_id \
              WHERE e.id = $1 AND e.workspace_id = $2 \
                AND f.namespace = 'egret.dbt' AND f.flow_id = $3 AND f.managed_by = 'dbt')",
        )
        .bind(execution)
        .bind(ws)
        .bind(format!("job-{job}"))
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// A run's status and error, scoped to the workspace.
    pub async fn progress_of(
        &self,
        ws: Uuid,
        run: Uuid,
    ) -> Result<Option<(String, Option<String>)>> {
        sqlx::query_as(
            "SELECT r.status, r.error FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
             WHERE r.id = $1 AND p.workspace_id = $2",
        )
        .bind(run)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Every job with a schedule: (workspace, job, cron, timezone, enabled, created_by).
    /// Take the reconcile lock for one pass: `None` when another replica holds it. The lock is
    /// transaction-scoped, so dropping the returned transaction (or a crash) releases it.
    pub async fn try_reconcile_lock(
        &self,
    ) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let got: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtextextended('dbt-job-flows-reconcile', 0))",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        Ok(got.then_some(tx))
    }

    pub async fn scheduled_jobs(
        &self,
    ) -> Result<Vec<(Uuid, Uuid, String, String, bool, Option<Uuid>)>> {
        sqlx::query_as(
            "SELECT p.workspace_id, j.id, j.schedule_cron, j.schedule_timezone, \
                    (j.enabled AND NOT EXISTS (SELECT 1 FROM dbt.environments e \
                    JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id \
                     AND rp.project_id = e.project_id AND rp.name = j.name AND rp.errors = '[]'::jsonb \
                   WHERE e.id = j.environment_id)), j.created_by \
             FROM dbt.jobs j JOIN dbt.projects p ON p.id = j.project_id \
             WHERE j.schedule_cron IS NOT NULL AND j.schedule_timezone IS NOT NULL",
        )
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The run-as service account of a run's environment, created now if the environment
    /// predates the account (it is made with the environment since #1046). It starts with no
    /// rights; the actor on record is whoever created the environment.
    pub async fn ensure_run_as_account(&self, plan: &RunPlanRow) -> Result<()> {
        let by: Option<Uuid> =
            sqlx::query_scalar("SELECT created_by FROM dbt.environments WHERE id = $1")
                .bind(plan.environment_id)
                .fetch_one(&self.db.pool)
                .await
                .map_err(internal)?;
        let Some(by) = by else { return Ok(()) };
        crate::deploy_store::DeployRepo::new(self.db.clone())
            .ensure_run_as_account(plan.workspace_id, &plan.run_as_principal, by)
            .await
    }

    /// The effective dbt version of a job's environment: the environment's, or the project's
    /// when the environment's is empty (D3). `None` when the job does not exist in this workspace.
    pub async fn job_dbt_version(
        &self,
        ws: Uuid,
        project: Uuid,
        job: Uuid,
    ) -> Result<Option<String>> {
        sqlx::query_scalar(
            "SELECT CASE WHEN btrim(e.dbt_version) = '' THEN p.dbt_version ELSE e.dbt_version END \
               FROM dbt.jobs j JOIN dbt.environments e ON e.id = j.environment_id \
               JOIN dbt.projects p ON p.id = j.project_id \
              WHERE j.id = $1 AND j.project_id = $2 AND p.workspace_id = $3",
        )
        .bind(job)
        .bind(project)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether the environment has write-audit-publish turned on now.
    pub async fn environment_wap_enabled(&self, env: Uuid) -> Result<bool> {
        crate::wap::environment_wap_enabled(&self.db.pool, env)
            .await
            .map_err(internal)
    }

    pub async fn plan(&self, run: Uuid) -> Result<Option<RunPlanRow>> {
        let row: Option<RunPlanRow> = sqlx::query_as(
            "SELECT r.id, r.project_id, p.workspace_id, r.job_id, (r.purpose = 'freshness') AS freshness, r.environment_id, r.git_ref, \
             CASE WHEN r.pipeline_name IS NULL THEN COALESCE(r.steps_override, j.steps, ARRAY[]::text[]) \
                  ELSE ARRAY(SELECT s.command FROM dbt.job_run_steps s WHERE s.run_id = r.id ORDER BY s.idx) END AS steps, \
             COALESCE(j.timeout_s, 14400) AS timeout_s, COALESCE(j.generate_docs, false) AS generate_docs, \
             e.git_ref AS env_git_ref, e.target_catalog, e.target_schema, \
             CASE WHEN btrim(e.dbt_version) = '' THEN p.dbt_version ELSE e.dbt_version END AS dbt_version, \
             e.env_vars, e.secret_env, e.run_as_principal, r.release_id, CASE WHEN r.release_id IS NOT NULL THEN r.git_sha END AS pinned_sha, p.engine_database_id, p.repo_url, p.default_branch, p.subdirectory, \
             j.defer_environment_id, j.defer_job_id \
             FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
             LEFT JOIN dbt.jobs j ON j.id = r.job_id JOIN dbt.environments e ON e.id = r.environment_id \
             WHERE r.id = $1",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let Some(mut row) = row else { return Ok(None) };
        row.secret_values = self.read_secrets(&row).await?;
        Ok(Some(row))
    }

    /// The values behind the environment's `secret_env`, from this workspace's secrets only.
    /// A secret that is gone fails the run's start: it must not run without it.
    async fn read_secrets(&self, row: &RunPlanRow) -> Result<SecretValues> {
        let Some(map) = row.secret_env.as_object().filter(|m| !m.is_empty()) else {
            return Ok(SecretValues::default());
        };
        // CI and freshness runs never get secrets.
        if row.freshness {
            return Ok(SecretValues::default());
        }
        let Some(store) = &self.secrets else {
            return Err(Error::Internal(anyhow::anyhow!(
                "the environment names secrets and no secret store is configured"
            )));
        };
        let mut out = std::collections::BTreeMap::new();
        for (var, name) in map {
            let Some(name) = name.as_str() else { continue };
            let typed = store
                .resolve_typed_by_name(row.workspace_id, name)
                .await
                .map_err(|_| {
                    Error::Internal(anyhow::anyhow!(
                        "the secret for {var} cannot be read (it may have been deleted)"
                    ))
                })?;
            let v = typed.data.get("value").cloned().unwrap_or_default();
            if !v.is_empty() {
                out.insert(var.clone(), v);
            }
        }
        Ok(SecretValues(out))
    }

    /// queued -> running. `false` when it is no longer queued (cancelled meanwhile) or the job
    /// already has a running run (the unique index): the run stays as it is.
    /// Take a queued run, unless its workspace already has `cap` runs running. The check and the
    /// update are one transaction under a per-workspace lock, so replicas cannot overshoot it.
    pub async fn claim(&self, run: Uuid, owner: &str, cap: i64) -> Result<bool> {
        Ok(self.claim_run(run, owner, cap).await? == Claim::Taken)
    }

    /// [`Self::claim`], telling apart the one call that ended the run as refused: whoever made
    /// that call owes the run its notice.
    pub(crate) async fn claim_run(&self, run: Uuid, owner: &str, cap: i64) -> Result<Claim> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let ws: Option<Uuid> = sqlx::query_scalar(
            "SELECT p.workspace_id FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
             WHERE r.id = $1",
        )
        .bind(run)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some(ws) = ws else { return Ok(Claim::No) };
        // A run queued before write-audit-publish was switched on (or a job run made before it):
        // it builds models and this environment must not publish without the audit. End it here,
        // before any pod is made.
        if crate::wap::run_builds_models_in_wap(&mut *tx, run)
            .await
            .map_err(internal)?
        {
            let ended = sqlx::query(
                "UPDATE dbt.job_runs SET status = 'error', error = $2, finished_at = now() \
                 WHERE id = $1 AND status = 'queued'",
            )
            .bind(run)
            .bind(crate::wap::build_refused_error())
            .execute(&mut *tx)
            .await
            .map_err(internal)?
            .rows_affected();
            tx.commit().await.map_err(internal)?;
            return Ok(if ended == 1 {
                Claim::Refused
            } else {
                Claim::No
            });
        }
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('dbt-run-slots:' || $1::text, 0))",
        )
        .bind(ws)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        // The pool of the pipeline gives the slot or the run keeps waiting (its wait is kept).
        if crate::pool_store::acquire_in(&mut tx, run).await? == crate::pool_store::Admission::Wait
        {
            tx.commit().await.map_err(internal)?;
            return Ok(Claim::No);
        }
        let res = sqlx::query(
            "UPDATE dbt.job_runs SET status='running', started_at=now(), claimed_by=$2, \
             heartbeat_at=now() WHERE id=$1 AND status='queued' AND executor='jobrunner' \
             AND (SELECT count(*) FROM dbt.job_runs rr JOIN dbt.projects pp ON pp.id = rr.project_id \
                   WHERE rr.status = 'running' AND pp.workspace_id = $3) < $4",
        )
        .bind(run)
        .bind(owner)
        .bind(ws)
        .bind(cap)
        .execute(&mut *tx)
        .await;
        match res {
            // A claim that did not happen (cap reached, taken): the slot is not kept.
            Ok(r) if r.rows_affected() == 0 => Ok(Claim::No),
            Ok(_) => {
                tx.commit().await.map_err(internal)?;
                Ok(Claim::Taken)
            }
            Err(sqlx::Error::Database(d)) if d.is_unique_violation() => Ok(Claim::No),
            Err(e) => Err(internal(e)),
        }
    }

    /// The driver's lease: `true` while this owner still holds the run (it is `running` and
    /// `claimed_by` is still `owner`).
    pub async fn heartbeat(&self, run: Uuid, owner: &str) -> Result<bool> {
        let n = sqlx::query(
            "UPDATE dbt.job_runs SET heartbeat_at = now() \
             WHERE id=$1 AND claimed_by=$2 AND status='running'",
        )
        .bind(run)
        .bind(owner)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n == 1)
    }

    pub async fn set_pod(&self, run: Uuid, pod: Option<&str>, sha: Option<&str>) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_runs SET pod_ref = $2, git_sha = COALESCE($3, git_sha) WHERE id = $1",
        )
        .bind(run)
        .bind(pod)
        .bind(sha)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The job of a run: its name and who to tell when the run ends.
    pub async fn job_notifications(
        &self,
        run: Uuid,
    ) -> Result<Option<(String, egret_dbt_api::DbtJobNotifications)>> {
        let row: Option<(String, serde_json::Value)> = sqlx::query_as(
            "SELECT j.name, j.notifications FROM dbt.job_runs r \
             JOIN dbt.jobs j ON j.id = r.job_id WHERE r.id = $1",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(row.map(|(name, n)| (name, serde_json::from_value(n).unwrap_or_default())))
    }

    /// `(step_type, params)` of each step of a run, in order. Both are `None` for a job's step.
    pub async fn step_meta(
        &self,
        run: Uuid,
    ) -> Result<Vec<(Option<String>, Option<serde_json::Value>)>> {
        sqlx::query_as(
            "SELECT step_type, params FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx",
        )
        .bind(run)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The pipeline a run is of (`None` for a job's run).
    pub async fn pipeline_name(&self, run: Uuid) -> Result<Option<String>> {
        let name: Option<Option<String>> =
            sqlx::query_scalar("SELECT pipeline_name FROM dbt.job_runs WHERE id = $1")
                .bind(run)
                .fetch_optional(&self.db.pool)
                .await
                .map_err(internal)?;
        Ok(name.flatten())
    }

    /// The address a `notify` step's `to` means in this workspace: the stored email of an active
    /// user who holds a grant in it, named by id or by that email (any case). `None` when it is
    /// nobody's there, so a step cannot reach into another workspace's users or mail an outsider.
    pub async fn recipient_email(&self, workspace: Uuid, to: &str) -> Result<Option<String>> {
        let to = to.trim();
        let (id, email): (Option<Uuid>, Option<String>) = match Uuid::parse_str(to) {
            Ok(u) => (Some(u), None),
            Err(_) => (None, Some(to.to_lowercase())),
        };
        sqlx::query_scalar(
            "SELECT u.email::text FROM users u JOIN access_grants g \
               ON g.principal_type = 'user' AND g.principal_id = u.id \
              WHERE g.scope_type = 'workspace' AND g.scope_id = $1 AND u.status = 'active' \
                AND (u.id = $2 OR lower(u.email::text) = $3) LIMIT 1",
        )
        .bind(workspace)
        .bind(id)
        .bind(email)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// A `notify` step was tried at the end of its run: `success`, or `error` with the fixed code
    /// of why (never an address, a URL or what a receiver said).
    pub async fn step_notified(
        &self,
        run: Uuid,
        idx: i32,
        outcome: std::result::Result<(), &str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status = $3, error = $4, \
                    started_at = COALESCE(started_at, now()), finished_at = now() \
              WHERE run_id = $1 AND idx = $2",
        )
        .bind(run)
        .bind(idx)
        .bind(if outcome.is_ok() { "success" } else { "error" })
        .bind(outcome.err())
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The step ids of a run, in order (`None` for a row that has none).
    pub async fn step_ids(&self, run: Uuid) -> Result<Vec<Option<String>>> {
        sqlx::query_scalar("SELECT step_id FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx")
            .bind(run)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    /// Whether this partition of the asset is published in the environment: by a pipeline run
    /// that is still a success (a deleted run, or one no longer successful, leaves the partition
    /// unpublished), or by an external publish (`published_by` set, no run).
    pub async fn asset_published(&self, env: Uuid, asset: &str, partition: &str) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.asset_partitions ap \
               LEFT JOIN dbt.job_runs r ON r.id = ap.run_id \
              WHERE ap.environment_id = $1 AND ap.asset = $2 AND ap.partition_key = $3 \
                AND (r.status = 'success' OR (ap.run_id IS NULL AND ap.published_by IS NOT NULL)))",
        )
        .bind(env)
        .bind(asset)
        .bind(partition)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Mark the run's partition as waiting for `asset` (`Some`), or running again (`None`).
    pub async fn set_waiting(&self, run: Uuid, asset: Option<&str>) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.partition_state SET status = CASE WHEN $2::text IS NULL THEN 'running' \
               ELSE 'waiting_asset' END, asset_key = $2, updated_at = now() \
             WHERE run_id = $1 AND status IN ('running','waiting_asset')",
        )
        .bind(run)
        .bind(asset)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        // The reason a run waits is stored too, for the Runs list (`waiting`, #1139).
        match asset {
            Some(key) => {
                sqlx::query(
                    "INSERT INTO dbt.run_waits (run_id, kind, asset_key, asset_partition) \
                     SELECT r.id, 'asset', $2, r.partition_key FROM dbt.job_runs r WHERE r.id = $1 \
                     ON CONFLICT (run_id) DO UPDATE SET asset_key = EXCLUDED.asset_key, \
                       asset_partition = EXCLUDED.asset_partition \
                     WHERE dbt.run_waits.kind = 'asset'",
                )
                .bind(run)
                .bind(key)
                .execute(&self.db.pool)
                .await
                .map_err(internal)?;
            }
            None => {
                sqlx::query("DELETE FROM dbt.run_waits WHERE run_id = $1 AND kind = 'asset'")
                    .bind(run)
                    .execute(&self.db.pool)
                    .await
                    .map_err(internal)?;
            }
        }
        Ok(())
    }

    /// What a running step has finished so far (see `run_progress`). Only a running run takes it.
    pub async fn set_progress(&self, run: Uuid, done: i32, total: Option<i32>) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_runs SET models_done = $2, models_total = $3 \
             WHERE id = $1 AND status = 'running'",
        )
        .bind(run)
        .bind(done)
        .bind(total)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn pod_of(&self, run: Uuid) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT pod_ref FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
            .map(Option::flatten)
    }

    /// Move to a final status unless already final. `true` when this call ended it. Steps still
    /// `queued` or `running` follow the run (`cancelled` / `error` / `timed_out`).
    pub async fn finish(
        &self,
        run: Uuid,
        status: DbtRunStatus,
        error: Option<&str>,
    ) -> Result<bool> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let n = sqlx::query(
            "UPDATE dbt.job_runs SET status=$2, error=$3, finished_at=now() \
             WHERE id=$1 AND status IN ('queued','running')",
        )
        .bind(run)
        .bind(status_str(status))
        .bind(error)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        if n == 1 {
            sqlx::query(
                "UPDATE dbt.job_run_steps SET status = CASE WHEN status='running' THEN $2 \
                 ELSE 'cancelled' END, finished_at=now() WHERE run_id=$1 AND status IN ('queued','running')",
            )
            .bind(run)
            .bind(status_str(status))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            // A run that ended waits for nothing; its slot (`pool_id` while running) is free now.
            sqlx::query("DELETE FROM dbt.run_waits WHERE run_id = $1")
                .bind(run)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(n == 1)
    }

    /// End an engine run that was never bound: `queued` with no execution. One statement, so a
    /// `StartRun` that binds it a moment earlier wins and the run stays `running`. `true` when
    /// this call ended it.
    pub async fn finish_unstarted(
        &self,
        run: Uuid,
        status: DbtRunStatus,
        error: Option<&str>,
    ) -> Result<bool> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let n = sqlx::query(
            "UPDATE dbt.job_runs SET status=$2, error=$3, finished_at=now() \
             WHERE id=$1 AND executor='engine' AND status='queued' \
               AND workflow_execution_id IS NULL",
        )
        .bind(run)
        .bind(status_str(status))
        .bind(error)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        if n == 1 {
            sqlx::query(
                "UPDATE dbt.job_run_steps SET status = 'cancelled', finished_at=now() \
                 WHERE run_id=$1 AND status IN ('queued','running')",
            )
            .bind(run)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(n == 1)
    }

    pub async fn request_cancel(&self, run: Uuid) -> Result<()> {
        sqlx::query("UPDATE dbt.job_runs SET cancel_requested = true WHERE id = $1")
            .bind(run)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub async fn cancel_requested(&self, run: Uuid) -> Result<bool> {
        sqlx::query_scalar("SELECT cancel_requested FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
            .map(|v| v.unwrap_or(false))
    }

    pub async fn step_start(&self, run: Uuid, idx: i32) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status='running', started_at=now() \
             WHERE run_id=$1 AND idx=$2 AND status='queued'",
        )
        .bind(run)
        .bind(idx)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    // ── Engine-driven runs (R1.5 PR 5a) ─────────────────────────────────────────────────────
    // A run with `executor = 'engine'` is driven by a workflow execution (StartRun, RunStep,
    // FinishRun): the JobRunner never claims, heartbeats or reaps it (see `queued`, `claim`,
    // `reap_stale`), so the rows below are the only way it moves.

    /// R1.5 PR 5b: bind a run dbt made for the engine (`executor = 'engine'`, still `queued`
    /// with no execution) to the execution that starts it: it is `running` from now on.
    /// Idempotent for the same execution (an engine retry of `StartRun`).
    pub async fn engine_bind(
        &self,
        ws: Uuid,
        env: Uuid,
        pipeline: &str,
        run: Uuid,
        execution: Uuid,
    ) -> Result<Bound> {
        if crate::wap::run_builds_models_in_wap(&self.db.pool, run)
            .await
            .map_err(internal)?
        {
            sqlx::query(
                "UPDATE dbt.job_runs SET status = 'error', error = $2, finished_at = now() \
                 WHERE id = $1 AND status = 'queued'",
            )
            .bind(run)
            .bind(crate::wap::build_refused_error())
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
            return Ok(Bound::Ended);
        }
        let moved = sqlx::query(
            "UPDATE dbt.job_runs r SET status = 'running', started_at = now(), \
                    claimed_by = 'engine', workflow_execution_id = $5 \
              FROM dbt.projects p \
              WHERE r.id = $1 AND p.id = r.project_id AND p.workspace_id = $2 \
                AND r.environment_id = $3 AND r.pipeline_name = $4 \
                AND r.executor = 'engine' AND r.status = 'queued' \
                AND r.workflow_execution_id IS NULL",
        )
        .bind(run)
        .bind(ws)
        .bind(env)
        .bind(pipeline)
        .bind(execution)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        if moved > 0 {
            return Ok(Bound::Yes);
        }
        let row: Option<(Option<Uuid>, String)> = sqlx::query_as(
            "SELECT r.workflow_execution_id, r.status::text FROM dbt.job_runs r \
               JOIN dbt.projects p ON p.id = r.project_id \
              WHERE r.id = $1 AND p.workspace_id = $2 AND r.environment_id = $3 \
                AND r.pipeline_name = $4 AND r.executor = 'engine'",
        )
        .bind(run)
        .bind(ws)
        .bind(env)
        .bind(pipeline)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(match row {
            Some((Some(x), _)) if x == execution => Bound::Yes,
            Some((None, status)) if status != "queued" && status != "running" => Bound::Ended,
            _ => Bound::No,
        })
    }

    /// The step of a run named by the pipeline's step id: `(idx, command, step_type, params)`.
    pub async fn step_by_id(
        &self,
        run: Uuid,
        step_id: &str,
    ) -> Result<Option<(i32, String, Option<String>, Option<serde_json::Value>)>> {
        sqlx::query_as(
            "SELECT idx, command, step_type, params FROM dbt.job_run_steps \
              WHERE run_id = $1 AND step_id = $2",
        )
        .bind(run)
        .bind(step_id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// A RunStep attempt starts: the step is `running` (again, on a retry) with its attempt.
    pub async fn step_attempt_start(&self, run: Uuid, idx: i32, attempt: i32) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status='running', attempt=$3, error=NULL, \
             started_at=COALESCE(started_at, now()), finished_at=NULL \
             WHERE run_id=$1 AND idx=$2 AND status IN ('queued','running','error','timed_out')",
        )
        .bind(run)
        .bind(idx)
        .bind(attempt)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// A RunStep attempt ends: status, what the task reports and its one-line failure.
    pub async fn step_attempt_end(
        &self,
        run: Uuid,
        idx: i32,
        status: DbtRunStatus,
        outputs: Option<&serde_json::Value>,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status=$3, outputs=$4, error=$5, finished_at=now() \
             WHERE run_id=$1 AND idx=$2 AND status='running'",
        )
        .bind(run)
        .bind(idx)
        .bind(status_str(status))
        .bind(outputs)
        .bind(error)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// A RunStep attempt ends `skipped` (a `soft_fail` sensor whose own timeout fired).
    pub async fn step_attempt_end_skipped(
        &self,
        run: Uuid,
        idx: i32,
        outputs: &serde_json::Value,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status='skipped', outputs=$3, error=$4, \
             finished_at=now() WHERE run_id=$1 AND idx=$2 AND status='running'",
        )
        .bind(run)
        .bind(idx)
        .bind(outputs)
        .bind(error)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// A step of the legacy runner ends `skipped` (a `soft_fail` `wait_asset` timeout).
    pub async fn step_finish_skipped(
        &self,
        run: Uuid,
        idx: i32,
        outputs: &serde_json::Value,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status='skipped', outputs=$3, error=$4, \
             finished_at=now() WHERE run_id=$1 AND idx=$2 AND status='running'",
        )
        .bind(run)
        .bind(idx)
        .bind(outputs)
        .bind(error)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The pinned pipeline spec of a run's release, when the run is a pipeline with one.
    pub async fn pipeline_spec(&self, run: Uuid) -> Result<Option<DbtPipelineSpec>> {
        let spec: Option<Option<serde_json::Value>> = sqlx::query_scalar(
            "SELECT rp.spec FROM dbt.job_runs r \
               JOIN dbt.release_pipelines rp ON rp.release_id = r.release_id \
                AND rp.project_id = r.project_id AND rp.name = r.pipeline_name \
              WHERE r.id = $1 AND rp.errors = '[]'::jsonb",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(spec
            .flatten()
            .and_then(|v| serde_json::from_value::<DbtPipelineSpec>(v).ok()))
    }

    /// Marks queued steps of `run` named by `step_ids` as `skipped` with `error`.
    pub async fn skip_steps(
        &self,
        run: Uuid,
        step_ids: &[String],
        error: &str,
    ) -> Result<Vec<String>> {
        if step_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_scalar(
            "UPDATE dbt.job_run_steps SET status='skipped', error=$3, finished_at=now() \
             WHERE run_id=$1 AND step_id = ANY($2) AND status='queued' RETURNING step_id",
        )
        .bind(run)
        .bind(step_ids.to_vec())
        .bind(error)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The stored status of the step of `run` named `step_id`.
    pub async fn step_status_by_id(&self, run: Uuid, step_id: &str) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT status FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2")
            .bind(run)
            .bind(step_id)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
            .map(Option::flatten)
    }

    /// The stored status of the step at `idx`.
    pub async fn step_status_at(&self, run: Uuid, idx: i32) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT status FROM dbt.job_run_steps WHERE run_id=$1 AND idx=$2")
            .bind(run)
            .bind(idx)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
            .map(Option::flatten)
    }

    /// The pipeline `step_id` of the step at `idx`.
    pub async fn step_id_at(&self, run: Uuid, idx: i32) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT step_id FROM dbt.job_run_steps WHERE run_id=$1 AND idx=$2")
            .bind(run)
            .bind(idx)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
            .map(Option::flatten)
    }

    /// Whether the step at `idx` has `on_failure: continue`.
    pub async fn step_continue_on_failure(&self, run: Uuid, idx: i32) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT continue_on_failure FROM dbt.job_run_steps WHERE run_id=$1 AND idx=$2",
        )
        .bind(run)
        .bind(idx)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
        .map(|v| v.unwrap_or(false))
    }

    /// Engine runs still active whose execution ended more than `grace` ago: FinishRun did not
    /// settle them (a worker died, or a kill landed in the after phase). `(run, execution state)`.
    pub async fn engine_runs_orphaned(
        &self,
        grace: std::time::Duration,
        ws: Option<Uuid>,
    ) -> Result<Vec<(Uuid, String)>> {
        sqlx::query_as(
            "SELECT r.id, x.state FROM dbt.job_runs r \
               JOIN dbt.projects p ON p.id = r.project_id \
               JOIN workflow.executions x ON x.id = r.workflow_execution_id \
              WHERE r.executor = 'engine' AND r.status IN ('queued','running') \
                AND x.state IN ('SUCCESS','WARNING','FAILED','KILLED','CANCELLED') \
                AND x.ended_at < now() - make_interval(secs => $1) \
                AND ($2::uuid IS NULL OR p.workspace_id = $2)",
        )
        .bind(grace.as_secs_f64())
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Engine runs made for an execution that never started (dbt crashed between the two):
    /// still `queued` with no execution after `grace`.
    pub async fn engine_runs_unstarted(
        &self,
        grace: std::time::Duration,
        ws: Option<Uuid>,
    ) -> Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT r.id FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
              WHERE r.executor = 'engine' AND r.status = 'queued' \
                AND r.workflow_execution_id IS NULL \
                AND r.queued_at < now() - make_interval(secs => $1) \
                AND ($2::uuid IS NULL OR p.workspace_id = $2)",
        )
        .bind(grace.as_secs_f64())
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The first step of `run` that ended in error or timed out (one marked `on_failure: continue`
    /// is skipped: the run went on past it): `(status, one-line failure)`.
    pub async fn first_failed_step(&self, run: Uuid) -> Result<Option<(String, Option<String>)>> {
        sqlx::query_as(
            "SELECT status, error FROM dbt.job_run_steps \
              WHERE run_id = $1 AND status IN ('error','timed_out') AND NOT continue_on_failure \
              ORDER BY idx LIMIT 1",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether `run` reruns another one (a rerun from the failed step keeps only some steps).
    pub async fn is_rerun(&self, run: Uuid) -> Result<bool> {
        sqlx::query_scalar("SELECT retry_of IS NOT NULL FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_optional(&self.db.pool)
            .await
            .map(|b| b.unwrap_or(false))
            .map_err(internal)
    }

    /// The workflow execution that drives an engine run.
    pub async fn engine_execution(&self, run: Uuid) -> Result<Option<Uuid>> {
        sqlx::query_scalar("SELECT workflow_execution_id FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_optional(&self.db.pool)
            .await
            .map(Option::flatten)
            .map_err(internal)
    }

    /// The workspace and workflow execution of a run the engine drives, when it has one.
    pub async fn engine_execution_and_workspace(&self, run: Uuid) -> Result<Option<(Uuid, Uuid)>> {
        sqlx::query_as(
            "SELECT p.workspace_id, r.workflow_execution_id FROM dbt.job_runs r \
               JOIN dbt.projects p ON p.id = r.project_id \
              WHERE r.id = $1 AND r.executor = 'engine' \
                AND r.workflow_execution_id IS NOT NULL",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The state of the execution that drives `run`, when there is one.
    pub async fn engine_execution_state(&self, run: Uuid) -> Result<Option<String>> {
        sqlx::query_scalar(
            "SELECT x.state FROM dbt.job_runs r JOIN workflow.executions x \
               ON x.id = r.workflow_execution_id WHERE r.id = $1",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The engine's budget for a step ran out: the steps of `run` still running timed out.
    pub async fn steps_timed_out(&self, run: Uuid) -> Result<u64> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status='timed_out', error='the step timed out', \
             finished_at=now() WHERE run_id=$1 AND status='running'",
        )
        .bind(run)
        .execute(&self.db.pool)
        .await
        .map(|r| r.rows_affected())
        .map_err(internal)
    }

    pub async fn step_finish(&self, run: Uuid, idx: i32, status: DbtRunStatus) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status=$3, finished_at=now() \
             WHERE run_id=$1 AND idx=$2 AND status='running'",
        )
        .bind(run)
        .bind(idx)
        .bind(status_str(status))
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Append lines (already redacted) with consecutive `seq` after the step's last one.
    pub async fn append_logs(&self, run: Uuid, idx: i32, lines: &[(String, String)]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let last: Option<i64> = sqlx::query_scalar(
            "SELECT max(seq) FROM dbt.job_run_step_logs WHERE run_id=$1 AND idx=$2",
        )
        .bind(run)
        .bind(idx)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let mut seq = last.unwrap_or(0);
        for (level, message) in lines {
            seq += 1;
            sqlx::query(
                "INSERT INTO dbt.job_run_step_logs (run_id, idx, seq, level, message) \
                 VALUES ($1,$2,$3,$4,$5)",
            )
            .bind(run)
            .bind(idx)
            .bind(seq)
            .bind(level)
            .bind(message)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// Log page of one step, scoped to the workspace. `complete` once the step has ended.
    pub async fn logs_after(
        &self,
        ws: Uuid,
        project: Uuid,
        run: Uuid,
        idx: i32,
        after: u64,
    ) -> Result<DbtRunLogPage> {
        let status: Option<String> = sqlx::query_scalar(
            "SELECT s.status FROM dbt.job_run_steps s JOIN dbt.job_runs r ON r.id = s.run_id \
             JOIN dbt.projects p ON p.id = r.project_id \
             WHERE s.run_id=$1 AND s.idx=$2 AND r.project_id=$3 AND p.workspace_id=$4",
        )
        .bind(run)
        .bind(idx)
        .bind(project)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let Some(status) = status else {
            return Err(Error::NotFound("dbt run step".into()));
        };
        let rows: Vec<(i64, DateTime<Utc>, String, String)> = sqlx::query_as(
            "SELECT seq, ts, level, message FROM dbt.job_run_step_logs \
             WHERE run_id=$1 AND idx=$2 AND seq > $3 ORDER BY seq LIMIT 1001",
        )
        .bind(run)
        .bind(idx)
        .bind(after as i64)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        // One row more than the page: if it is there, the step is not read to the end yet, even
        // when it has ended.
        let more = rows.len() > 1000;
        let rows: Vec<_> = rows.into_iter().take(1000).collect();
        let last_seq = rows.last().map(|r| r.0 as u64).unwrap_or(after);
        Ok(DbtRunLogPage {
            lines: rows
                .into_iter()
                .map(|(seq, ts, level, message)| DbtRunLogLine {
                    seq: seq as u64,
                    ts,
                    level,
                    message,
                })
                .collect(),
            last_seq,
            complete: !more && is_final(parse_status(&status)),
        })
    }

    pub async fn put_artifact(&self, run: Uuid, name: &str, content: &[u8]) -> Result<()> {
        sqlx::query(
            "INSERT INTO dbt.job_run_artifacts (run_id, name, size, content) VALUES ($1,$2,$3,$4) \
             ON CONFLICT (run_id, name) DO UPDATE SET size = EXCLUDED.size, content = EXCLUDED.content",
        )
        .bind(run)
        .bind(name)
        .bind(content.len() as i64)
        .bind(content)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The manifest an environment defers to: the newest `success` run of any of its jobs that
    /// kept a (valid) `manifest.json`, when the environment is the project's *production* one
    /// (a staging run is never deferral state). Scoped to the workspace and project of the route; an
    /// environment of another project or workspace is `None`, like one with no state.
    pub async fn env_state(&self, ws: Uuid, project: Uuid, env: Uuid) -> Result<Option<StateRow>> {
        sqlx::query_as(
            "SELECT r.id AS run_id, COALESCE(r.finished_at, r.queued_at) AS at, r.git_sha, a.size \
             FROM dbt.job_runs r JOIN dbt.job_run_artifacts a ON a.run_id = r.id AND a.name = 'manifest.json' \
             JOIN dbt.projects p ON p.id = r.project_id \
             JOIN dbt.environments e ON e.id = r.environment_id AND e.deployment_type = 'production' \
             WHERE r.environment_id = $3 AND r.project_id = $2 AND p.workspace_id = $1 AND r.status = 'success' \
             AND r.purpose <> 'freshness' \
             ORDER BY r.finished_at DESC NULLS LAST, r.id DESC LIMIT 1",
        )
        .bind(ws)
        .bind(project)
        .bind(env)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// As [`Self::env_state`], for a job that defers to another job: that job's newest success.
    pub async fn job_state(&self, ws: Uuid, project: Uuid, job: Uuid) -> Result<Option<StateRow>> {
        sqlx::query_as(
            "SELECT r.id AS run_id, COALESCE(r.finished_at, r.queued_at) AS at, r.git_sha, a.size \
             FROM dbt.job_runs r JOIN dbt.job_run_artifacts a ON a.run_id = r.id AND a.name = 'manifest.json' \
             JOIN dbt.projects p ON p.id = r.project_id \
             WHERE r.job_id = $3 AND r.project_id = $2 AND p.workspace_id = $1 AND r.status = 'success' \
             ORDER BY r.finished_at DESC NULLS LAST, r.id DESC LIMIT 1",
        )
        .bind(ws)
        .bind(project)
        .bind(job)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The state a run's job defers to, with its manifest bytes. `None`: the job does not defer,
    /// or what it defers to has no state.
    pub async fn deferral_for(&self, plan: &RunPlanRow) -> Result<Deferral> {
        let row = if let Some(env) = plan.defer_environment_id {
            self.env_state(plan.workspace_id, plan.project_id, env)
                .await?
        } else if let Some(job) = plan.defer_job_id {
            self.job_state(plan.workspace_id, plan.project_id, job)
                .await?
        } else {
            return Ok(Deferral::None);
        };
        let Some(row) = row else {
            return Ok(Deferral::Missing);
        };
        Ok(self
            .state_manifest(row.run_id)
            .await?
            .map_or(Deferral::Missing, Deferral::State))
    }

    /// The manifest of a run that [`Self::env_state`] / [`Self::job_state`] named. Callers got the
    /// run id from those, which are scoped to the workspace and project.
    pub async fn state_manifest(&self, run: Uuid) -> Result<Option<Vec<u8>>> {
        sqlx::query_scalar(
            "SELECT content FROM dbt.job_run_artifacts WHERE run_id = $1 AND name = 'manifest.json'",
        )
        .bind(run)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// An artifact's bytes. Scoped to the workspace and project of the route.
    pub async fn artifact(
        &self,
        ws: Uuid,
        project: Uuid,
        run: Uuid,
        name: &str,
    ) -> Result<Vec<u8>> {
        let r: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT a.content FROM dbt.job_run_artifacts a JOIN dbt.job_runs r ON r.id = a.run_id \
             JOIN dbt.projects p ON p.id = r.project_id \
             WHERE a.run_id=$1 AND a.name=$2 AND r.project_id=$3 AND p.workspace_id=$4",
        )
        .bind(run)
        .bind(name)
        .bind(project)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        r.ok_or_else(|| Error::NotFound("dbt run artifact".into()))
    }

    /// Settle the runs nobody drives: `running` with a heartbeat older than `lease` (or none), or
    /// `queued` with a pod left by a start that never finished. The rows are taken
    /// `FOR UPDATE SKIP LOCKED` and ended in the same statement, so two replicas reaping at once
    /// never settle one run twice, and a run whose driver is alive (fresh heartbeat) is never
    /// touched. Returns (id, pod_ref) of the runs this call ended.
    pub async fn reap_stale(
        &self,
        ws: Option<Uuid>,
        lease: std::time::Duration,
        error: &str,
        skip: &[Uuid],
    ) -> Result<Vec<(Uuid, Option<String>)>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            "WITH stale AS ( \
               SELECT r.id FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
               WHERE r.executor = 'jobrunner' \
                 AND ((r.status = 'running' \
                       AND COALESCE(r.heartbeat_at, r.started_at, r.queued_at) \
                           < now() - make_interval(secs => $2)) \
                   OR (r.status = 'queued' AND r.pod_ref IS NOT NULL \
                       AND r.queued_at < now() - make_interval(secs => $2))) \
                 AND ($1::uuid IS NULL OR p.workspace_id = $1) \
                 AND r.id <> ALL($4::uuid[]) \
               FOR UPDATE OF r SKIP LOCKED) \
             UPDATE dbt.job_runs r SET status='error', error=$3, finished_at=now() \
             FROM stale WHERE r.id = stale.id RETURNING r.id, r.pod_ref",
        )
        .bind(ws)
        .bind(lease.as_secs_f64())
        .bind(error)
        .bind(skip)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
        for (id, _) in &rows {
            sqlx::query(
                "UPDATE dbt.job_run_steps SET status = CASE WHEN status='running' THEN 'error' \
                 ELSE 'cancelled' END, finished_at=now() WHERE run_id=$1 AND status IN ('queued','running')",
            )
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(rows)
    }

    /// Pods of every run that is still queued or running, of any replica: what is not in this
    /// list and not young is an orphan.
    pub async fn owned_pods(&self) -> Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT pod_ref FROM dbt.job_runs WHERE status IN ('queued','running') \
             AND pod_ref IS NOT NULL",
        )
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Which of `ids` are job runs, in any state.
    pub async fn job_run_ids(&self, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        sqlx::query_scalar("SELECT id FROM dbt.job_runs WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    /// Delete finished runs of `job` beyond the newest `keep` (steps, logs and artifacts go with
    /// them), except the newest `success`: it is what environments defer to and what the "last
    /// good run" shows, however many failures came after it. Returns how many.
    pub async fn retain(&self, job: Uuid, keep: i64) -> Result<u64> {
        let n = sqlx::query(
            "DELETE FROM dbt.job_runs WHERE id IN (SELECT id FROM dbt.job_runs WHERE job_id = $1 \
             AND status NOT IN ('queued','running') ORDER BY queued_at DESC, id DESC OFFSET $2) \
             AND id IS DISTINCT FROM (SELECT id FROM dbt.job_runs WHERE job_id = $1 \
             AND status = 'success' ORDER BY queued_at DESC, id DESC LIMIT 1) \
             AND id IS DISTINCT FROM (SELECT r.id FROM dbt.job_runs r \
             JOIN dbt.job_run_artifacts a ON a.run_id = r.id AND a.name = 'manifest.json' \
             WHERE r.environment_id = (SELECT environment_id FROM dbt.jobs WHERE id = $1) \
             AND r.status = 'success' AND r.purpose <> 'freshness' \
             ORDER BY r.finished_at DESC NULLS LAST, r.id DESC LIMIT 1)",
        )
        .bind(job)
        .bind(keep)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n)
    }

    pub async fn job_ids_with_runs(&self) -> Result<Vec<Uuid>> {
        sqlx::query_scalar("SELECT DISTINCT job_id FROM dbt.job_runs WHERE job_id IS NOT NULL")
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }
}
