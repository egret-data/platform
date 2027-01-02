//! `dbt.environments` and `dbt.jobs` access. **Every statement joins `dbt.projects` on
//! `workspace_id`**: an environment or job id from another workspace (or another project) is
//! indistinguishable from a missing one (404).

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::*;
use egret_metastore::Db;
use sqlx::FromRow;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone)]
pub struct DeployRepo {
    db: Db,
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// What a write hit besides a plain conflict, so the caller can answer with its machine code.
#[derive(Debug)]
pub enum EnvWriteError {
    /// The project already has a production environment.
    ProductionExists,
    /// The environment uses an Airflow instance.
    AirflowMapped,
    Other(Error),
}

impl From<Error> for EnvWriteError {
    fn from(e: Error) -> Self {
        Self::Other(e)
    }
}

// ── environments ────────────────────────────────────────────────────────────

#[derive(FromRow)]
struct EnvRow {
    id: Uuid,
    project_id: Uuid,
    name: String,
    deployment_type: String,
    git_ref: Option<String>,
    target_catalog: String,
    target_schema: String,
    dbt_version: String,
    env_vars: serde_json::Value,
    secret_env: serde_json::Value,
    run_as_principal: String,
    job_count: i64,
    release_id: Option<Uuid>,
    promotion_policy: serde_json::Value,
    wap: serde_json::Value,
    engine_runtime: bool,
    state_run_id: Option<Uuid>,
    state_at: Option<DateTime<Utc>>,
    has_redeploy_schedule: bool,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

macro_rules! job_select {
    () => {
        "SELECT j.id, j.project_id, j.environment_id, j.name, j.enabled, \
     j.steps, j.generate_docs, j.defer_environment_id, j.defer_job_id, j.timeout_s, \
     j.schedule_cron, j.schedule_timezone, j.api_trigger, j.on_overlap, j.notifications, \
     j.created_by, j.created_at, j.updated_at, \
     lr.id AS last_run_id, lr.status AS last_run_status, lr.finished_at AS last_run_finished_at \
     FROM dbt.jobs j \
     LEFT JOIN LATERAL (SELECT r.id, r.status, r.finished_at FROM dbt.job_runs r \
        WHERE r.job_id = j.id ORDER BY r.queued_at DESC, r.id DESC LIMIT 1) lr ON true \
     JOIN dbt.projects p ON p.id = j.project_id"
    };
}

macro_rules! env_select {
    () => {
        "SELECT e.id, e.project_id, e.name, e.deployment_type, e.git_ref, \
     e.target_catalog, e.target_schema, e.dbt_version, e.env_vars, e.secret_env, e.run_as_principal, \
     e.release_id, e.promotion_policy, e.wap, e.engine_runtime, \
     (SELECT count(*) FROM dbt.jobs j WHERE j.environment_id = e.id) AS job_count, \
     st.id AS state_run_id, st.at AS state_at, \
     EXISTS (SELECT 1 FROM dbt.redeploy_schedules rs WHERE rs.environment_id = e.id) \
       AS has_redeploy_schedule, \
     e.created_by, e.created_at, e.updated_at \
     FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
     LEFT JOIN LATERAL (SELECT r.id, COALESCE(r.finished_at, r.queued_at) AS at \
       FROM dbt.job_runs r JOIN dbt.job_run_artifacts a ON a.run_id = r.id AND a.name = 'manifest.json' \
       WHERE r.environment_id = e.id AND e.deployment_type = 'production' AND r.status = 'success' \
         AND r.purpose <> 'freshness' \
       ORDER BY r.finished_at DESC NULLS LAST, r.id DESC LIMIT 1) st ON true"
    };
}

fn deployment_type(s: &str) -> DbtDeploymentType {
    if s == "production" {
        DbtDeploymentType::Production
    } else {
        DbtDeploymentType::Staging
    }
}

fn deployment_type_str(t: DbtDeploymentType) -> &'static str {
    match t {
        DbtDeploymentType::Production => "production",
        DbtDeploymentType::Staging => "staging",
    }
}

/// The column default, for a row whose policy no longer parses.
fn default_promotion_policy() -> DbtPromotionPolicy {
    DbtPromotionPolicy {
        mode: DbtPromotionMode::Manual,
        source_env: None,
        required_approvals: 0,
        allow_self_approval: false,
        wait_minutes: 0,
        freeze_windows: Vec::new(),
    }
}

impl From<EnvRow> for DbtEnvironmentDto {
    fn from(r: EnvRow) -> Self {
        let env_vars: BTreeMap<String, String> =
            serde_json::from_value(r.env_vars).unwrap_or_default();
        let secret_env: BTreeMap<String, String> =
            serde_json::from_value(r.secret_env).unwrap_or_default();
        DbtEnvironmentDto {
            id: r.id,
            project_id: r.project_id,
            name: r.name,
            kind: "deployment".into(),
            deployment_type: deployment_type(&r.deployment_type),
            git_ref: r.git_ref,
            target_catalog: r.target_catalog,
            target_schema: r.target_schema,
            dbt_version: r.dbt_version,
            env_vars,
            secret_env,
            run_as: DbtRunAs {
                principal: r.run_as_principal,
            },
            job_count: r.job_count,
            release_id: r.release_id,
            promotion_policy: serde_json::from_value(r.promotion_policy)
                .unwrap_or_else(|_| default_promotion_policy()),
            wap: crate::wap::wap_state(&r.wap),
            engine_runtime: r.engine_runtime,
            state: r
                .state_run_id
                .zip(r.state_at)
                .map(|(run_id, at)| DbtEnvironmentState { run_id, at }),
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
            viewer_can: None,
            has_redeploy_schedule: r.has_redeploy_schedule,
            wap_stopped_jobs: Vec::new(),
        }
    }
}

/// Validated values of an environment; update replaces every column with these.
pub struct NewEnvironment {
    pub name: String,
    pub deployment_type: DbtDeploymentType,
    pub git_ref: Option<String>,
    pub target_catalog: String,
    pub target_schema: String,
    pub dbt_version: String,
    pub env_vars: BTreeMap<String, String>,
    pub secret_env: BTreeMap<String, String>,
    pub run_as_principal: String,
}

fn env_write_error(e: sqlx::Error) -> EnvWriteError {
    if let sqlx::Error::Database(d) = &e {
        // The rules of migration 0333: the trigger on a change, the foreign key on a delete.
        if matches!(
            d.constraint(),
            Some("environments_airflow_mapped" | "environment_instances_environment")
        ) {
            return EnvWriteError::AirflowMapped;
        }
        if d.is_unique_violation() {
            return if d.constraint() == Some("dbt_environments_one_production") {
                EnvWriteError::ProductionExists
            } else {
                EnvWriteError::Other(Error::Conflict(
                    "an environment with this name already exists".into(),
                ))
            };
        }
    }
    EnvWriteError::Other(internal(e))
}

impl DeployRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn list_environments(
        &self,
        ws: Uuid,
        project: Uuid,
    ) -> Result<Vec<DbtEnvironmentDto>> {
        let rows: Vec<EnvRow> = sqlx::query_as(concat!(
            env_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 ORDER BY e.name"
        ))
        .bind(ws)
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    pub async fn get_environment(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
    ) -> Result<DbtEnvironmentDto> {
        let row: Option<EnvRow> = sqlx::query_as(concat!(
            env_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 AND e.id = $3"
        ))
        .bind(ws)
        .bind(project)
        .bind(env)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        row.map(Into::into)
            .ok_or_else(|| Error::NotFound("dbt environment".into()))
    }

    /// The workspace service account behind a run-as principal: listed under Service accounts,
    /// and its engine username is exactly `principal`, so a grant an admin gives it (by the
    /// ordinary policy flow) is what the runner's token carries. Created once; an environment
    /// created again under the same name reuses it, with the grants it already has. It starts
    /// with no rights at all.
    pub async fn ensure_run_as_account(&self, ws: Uuid, principal: &str, by: Uuid) -> Result<()> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM service_accounts \
             WHERE scope = 'workspace' AND workspace_id = $1 AND name = $2)",
        )
        .bind(ws)
        .bind(principal)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        if exists {
            return Ok(());
        }
        let sa = egret_auth::service_accounts::ServiceAccountRepo::new(self.db.pool.clone())
            .create(
                egret_auth::service_accounts::SaScope::Workspace,
                Some(ws),
                principal,
                "dbt deployment principal: the identity this environment's jobs run as. It has no \
                 data rights until an admin grants them.",
                by,
            )
            .await?;
        // The engine username is the principal itself (not a slug of the account's email), so the
        // name in the token and the name in a policy are the same string.
        sqlx::query("UPDATE users SET username = $2 WHERE id = $1 AND username IS NULL")
            .bind(sa.user_id)
            .bind(principal)
            .execute(&self.db.pool)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_unique_violation() => Error::Conflict(format!(
                    "the engine name {principal} was used before; pick another environment name"
                )),
                _ => internal(e),
            })?;
        Ok(())
    }

    pub async fn insert_environment(
        &self,
        ws: Uuid,
        project: Uuid,
        by: Uuid,
        e: &NewEnvironment,
    ) -> std::result::Result<DbtEnvironmentDto, EnvWriteError> {
        let mut policy = crate::release_store::default_policy(
            &e.name,
            e.deployment_type == DbtDeploymentType::Production,
        );
        let names: Vec<String> = crate::release_store::default_source_names(&e.name)
            .iter()
            .map(|n| (*n).to_owned())
            .collect();
        if policy.mode == egret_dbt_api::DbtPromotionMode::Auto && !names.is_empty() {
            policy.source_env = sqlx::query_scalar(
                "SELECT e.id FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
                 WHERE p.workspace_id = $1 AND p.id = $2 AND lower(e.name) = ANY($3) \
                 ORDER BY e.name LIMIT 1",
            )
            .bind(ws)
            .bind(project)
            .bind(&names)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)?;
        }
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO dbt.environments (project_id, name, deployment_type, git_ref, \
             target_catalog, target_schema, dbt_version, env_vars, run_as_principal, created_by, \
             promotion_policy, secret_env) \
             SELECT p.id, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13 FROM dbt.projects p \
             WHERE p.workspace_id = $1 AND p.id = $2 RETURNING id",
        )
        .bind(ws)
        .bind(project)
        .bind(&e.name)
        .bind(deployment_type_str(e.deployment_type))
        .bind(&e.git_ref)
        .bind(&e.target_catalog)
        .bind(&e.target_schema)
        .bind(&e.dbt_version)
        .bind(serde_json::to_value(&e.env_vars).unwrap_or_default())
        .bind(&e.run_as_principal)
        .bind(by)
        .bind(serde_json::to_value(&policy).unwrap_or_default())
        .bind(serde_json::to_value(&e.secret_env).unwrap_or_default())
        .fetch_optional(&self.db.pool)
        .await
        .map_err(env_write_error)?;
        let id = id.ok_or_else(|| Error::NotFound("dbt project".into()))?;
        Ok(self.get_environment(ws, project, id).await?)
    }

    /// Which of the secret `names` the workspace has.
    pub async fn secrets_present(&self, ws: Uuid, names: &[String]) -> Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT name FROM workspace_secrets WHERE workspace_id = $1 AND name = ANY($2)",
        )
        .bind(ws)
        .bind(names)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn update_environment(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        e: &NewEnvironment,
        engine_runtime: Option<bool>,
    ) -> std::result::Result<DbtEnvironmentDto, EnvWriteError> {
        // One statement: the switch (when asked) changes with the rest of the environment or not
        // at all. It sends the scheduled pipelines of `env` to the Workflows engine (or back);
        // the hidden flows follow on the next reconcile and runs in flight finish where they began.
        let n = sqlx::query(
            "UPDATE dbt.environments e SET name=$4, deployment_type=$5, git_ref=$6, \
             target_catalog=$7, target_schema=$8, dbt_version=$9, env_vars=$10, \
             run_as_principal=$11, engine_runtime=COALESCE($12, e.engine_runtime), secret_env=$13, \
             updated_at=now() \
             FROM dbt.projects p WHERE p.id = e.project_id AND p.workspace_id = $1 \
             AND p.id = $2 AND e.id = $3",
        )
        .bind(ws)
        .bind(project)
        .bind(env)
        .bind(&e.name)
        .bind(deployment_type_str(e.deployment_type))
        .bind(&e.git_ref)
        .bind(&e.target_catalog)
        .bind(&e.target_schema)
        .bind(&e.dbt_version)
        .bind(serde_json::to_value(&e.env_vars).unwrap_or_default())
        .bind(&e.run_as_principal)
        .bind(engine_runtime)
        .bind(serde_json::to_value(&e.secret_env).unwrap_or_default())
        .execute(&self.db.pool)
        .await
        .map_err(env_write_error)?
        .rows_affected();
        if n == 0 {
            return Err(Error::NotFound("dbt environment".into()).into());
        }
        Ok(self.get_environment(ws, project, env).await?)
    }

    /// Jobs that run in `env` or defer to it. A deletion is refused while there are any.
    pub async fn jobs_using_environment(&self, env: Uuid) -> Result<i64> {
        sqlx::query_scalar(
            "SELECT count(*) FROM dbt.jobs WHERE environment_id = $1 OR defer_environment_id = $1",
        )
        .bind(env)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn delete_environment(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
    ) -> std::result::Result<(), EnvWriteError> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT e.id FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2 AND e.id = $3",
        )
        .bind(ws)
        .bind(project)
        .bind(env)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        if found.is_none() {
            return Err(Error::NotFound("dbt environment".into()).into());
        }
        // Same lock order as record_adoption: every deployment row before the environment row.
        let _locks: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.deployments WHERE environment_id = $1 ORDER BY id FOR UPDATE",
        )
        .bind(env)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query("SELECT id FROM dbt.environments WHERE id = $1 FOR UPDATE")
            .bind(env)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let n = sqlx::query(
            "DELETE FROM dbt.environments e USING dbt.projects p WHERE p.id = e.project_id \
             AND p.workspace_id = $1 AND p.id = $2 AND e.id = $3",
        )
        .bind(ws)
        .bind(project)
        .bind(env)
        .execute(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d)
                if d.constraint() == Some("environment_instances_environment") =>
            {
                EnvWriteError::AirflowMapped
            }
            // A job was created between the check and the delete: RESTRICT holds the line.
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => {
                Error::Conflict("the environment still has jobs".into()).into()
            }
            _ => EnvWriteError::Other(internal(e)),
        })?
        .rows_affected();
        if n == 0 {
            return Err(Error::NotFound("dbt environment".into()).into());
        }
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// Run-as principals egret manages in `ws`: those of its environments. A principal name is
    /// only ever taken from this set (or derived by `principal_for`), never from free text.
    pub async fn workspace_principals(&self, ws: Uuid) -> Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT DISTINCT e.run_as_principal FROM dbt.environments e \
             JOIN dbt.projects p ON p.id = e.project_id WHERE p.workspace_id = $1",
        )
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether an environment of ANOTHER project of the workspace already uses `principal`
    /// (so a derived name must be made distinct instead of sharing data rights).
    pub async fn principal_used_elsewhere(
        &self,
        ws: Uuid,
        project: Uuid,
        principal: &str,
    ) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.environments e JOIN dbt.projects p \
             ON p.id = e.project_id WHERE p.workspace_id = $1 AND p.id <> $2 \
             AND e.run_as_principal = $3)",
        )
        .bind(ws)
        .bind(project)
        .bind(principal)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    // ── jobs ────────────────────────────────────────────────────────────────

    pub async fn list_jobs(
        &self,
        ws: Uuid,
        project: Uuid,
        environment: Option<Uuid>,
    ) -> Result<Vec<DbtJobDto>> {
        let rows: Vec<JobRow> = sqlx::query_as(concat!(
            job_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 \
             AND ($3::uuid IS NULL OR j.environment_id = $3) \
             ORDER BY j.name"
        ))
        .bind(ws)
        .bind(project)
        .bind(environment)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    pub async fn get_job(&self, ws: Uuid, project: Uuid, job: Uuid) -> Result<DbtJobDto> {
        let row: Option<JobRow> = sqlx::query_as(concat!(
            job_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 AND j.id = $3"
        ))
        .bind(ws)
        .bind(project)
        .bind(job)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        row.map(Into::into)
            .ok_or_else(|| Error::NotFound("dbt job".into()))
    }

    pub async fn insert_job(
        &self,
        ws: Uuid,
        project: Uuid,
        by: Uuid,
        j: &NewJob,
    ) -> Result<DbtJobDto> {
        let (denv, djob) = defer_cols(&j.defer_to);
        let (cron, tz) = schedule_cols(&j.schedule);
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO dbt.jobs (project_id, environment_id, name, enabled, steps, generate_docs, \
             defer_environment_id, defer_job_id, timeout_s, schedule_cron, schedule_timezone, \
             api_trigger, on_overlap, notifications, created_by) \
             SELECT p.id, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16 \
             FROM dbt.projects p WHERE p.workspace_id = $1 AND p.id = $2 RETURNING id",
        )
        .bind(ws)
        .bind(project)
        .bind(j.environment_id)
        .bind(&j.name)
        .bind(j.enabled)
        .bind(&j.steps)
        .bind(j.generate_docs)
        .bind(denv)
        .bind(djob)
        .bind(j.timeout_s)
        .bind(cron)
        .bind(tz)
        .bind(j.api_trigger)
        .bind(overlap_str(j.on_overlap))
        .bind(serde_json::to_value(&j.notifications).unwrap_or_default())
        .bind(by)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(job_write_error)?;
        let id = id.ok_or_else(|| Error::NotFound("dbt project".into()))?;
        self.get_job(ws, project, id).await
    }

    pub async fn update_job(
        &self,
        ws: Uuid,
        project: Uuid,
        job: Uuid,
        j: &NewJob,
    ) -> Result<DbtJobDto> {
        let (denv, djob) = defer_cols(&j.defer_to);
        let (cron, tz) = schedule_cols(&j.schedule);
        let n = sqlx::query(
            "UPDATE dbt.jobs j SET environment_id=$4, name=$5, enabled=$6, steps=$7, \
             generate_docs=$8, defer_environment_id=$9, defer_job_id=$10, timeout_s=$11, \
             schedule_cron=$12, schedule_timezone=$13, api_trigger=$14, on_overlap=$15, \
             notifications=$16, updated_at=now() \
             FROM dbt.projects p WHERE p.id = j.project_id AND p.workspace_id = $1 \
             AND p.id = $2 AND j.id = $3",
        )
        .bind(ws)
        .bind(project)
        .bind(job)
        .bind(j.environment_id)
        .bind(&j.name)
        .bind(j.enabled)
        .bind(&j.steps)
        .bind(j.generate_docs)
        .bind(denv)
        .bind(djob)
        .bind(j.timeout_s)
        .bind(cron)
        .bind(tz)
        .bind(j.api_trigger)
        .bind(overlap_str(j.on_overlap))
        .bind(serde_json::to_value(&j.notifications).unwrap_or_default())
        .execute(&self.db.pool)
        .await
        .map_err(job_write_error)?
        .rows_affected();
        if n == 0 {
            return Err(Error::NotFound("dbt job".into()));
        }
        self.get_job(ws, project, job).await
    }

    /// Jobs that defer to `job`.
    pub async fn jobs_deferring_to(&self, job: Uuid) -> Result<i64> {
        sqlx::query_scalar("SELECT count(*) FROM dbt.jobs WHERE defer_job_id = $1")
            .bind(job)
            .fetch_one(&self.db.pool)
            .await
            .map_err(internal)
    }

    pub async fn delete_job(&self, ws: Uuid, project: Uuid, job: Uuid) -> Result<()> {
        let n = sqlx::query(
            "DELETE FROM dbt.jobs j USING dbt.projects p WHERE p.id = j.project_id \
             AND p.workspace_id = $1 AND p.id = $2 AND j.id = $3",
        )
        .bind(ws)
        .bind(project)
        .bind(job)
        .execute(&self.db.pool)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => {
                Error::Conflict("another job defers to this job".into())
            }
            _ => internal(e),
        })?
        .rows_affected();
        if n == 0 {
            return Err(Error::NotFound("dbt job".into()));
        }
        Ok(())
    }
}

// ── job rows ────────────────────────────────────────────────────────────────

/// Validated values of a job; update replaces every column with these.
pub struct NewJob {
    pub environment_id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub steps: Vec<String>,
    pub generate_docs: bool,
    pub defer_to: Option<DbtDeferTo>,
    pub timeout_s: i32,
    pub schedule: Option<DbtJobSchedule>,
    pub api_trigger: bool,
    pub on_overlap: DbtOverlap,
    pub notifications: DbtJobNotifications,
}

fn defer_cols(d: &Option<DbtDeferTo>) -> (Option<Uuid>, Option<Uuid>) {
    match d {
        Some(DbtDeferTo::Environment { id }) => (Some(*id), None),
        Some(DbtDeferTo::Job { id }) => (None, Some(*id)),
        None => (None, None),
    }
}

fn schedule_cols(s: &Option<DbtJobSchedule>) -> (Option<&str>, Option<&str>) {
    match s {
        Some(s) => (Some(s.cron.as_str()), Some(s.timezone.as_str())),
        None => (None, None),
    }
}

fn overlap_str(o: DbtOverlap) -> &'static str {
    match o {
        DbtOverlap::Skip => "skip",
        DbtOverlap::Queue => "queue",
    }
}

fn job_write_error(e: sqlx::Error) -> Error {
    if let sqlx::Error::Database(d) = &e {
        if d.is_unique_violation() {
            return Error::Conflict("a job with this name already exists".into());
        }
        // The composite foreign keys: an environment or job of another project.
        if d.is_foreign_key_violation() {
            return Error::InvalidInput(
                "environment_id or defer_to does not exist in this project".into(),
            );
        }
    }
    internal(e)
}

#[derive(FromRow)]
struct JobRow {
    id: Uuid,
    project_id: Uuid,
    environment_id: Uuid,
    name: String,
    enabled: bool,
    steps: Vec<String>,
    generate_docs: bool,
    defer_environment_id: Option<Uuid>,
    defer_job_id: Option<Uuid>,
    timeout_s: i32,
    schedule_cron: Option<String>,
    schedule_timezone: Option<String>,
    api_trigger: bool,
    on_overlap: String,
    notifications: serde_json::Value,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    last_run_id: Option<Uuid>,
    last_run_status: Option<String>,
    last_run_finished_at: Option<DateTime<Utc>>,
}

/// The next time a schedule fires after now, in UTC; `None` without a schedule or one that
/// never fires. A job switched off has no next run (the caller checks), and a re-enabled job
/// never catches up on the runs it missed: this is only ever a time in the future.
pub(crate) fn next_run_at(cron: Option<&str>, timezone: Option<&str>) -> Option<DateTime<Utc>> {
    use chrono::TimeZone;
    use std::str::FromStr;
    let tz = chrono_tz::Tz::from_str(timezone?).ok()?;
    let c = croner::Cron::from_str(cron?.trim()).ok()?;
    let now = tz.from_utc_datetime(&Utc::now().naive_utc());
    c.find_next_occurrence(&now, false)
        .ok()
        .map(|n| n.with_timezone(&Utc))
}

impl From<JobRow> for DbtJobDto {
    fn from(r: JobRow) -> Self {
        let next = if r.enabled {
            next_run_at(r.schedule_cron.as_deref(), r.schedule_timezone.as_deref())
        } else {
            None
        };
        DbtJobDto {
            id: r.id,
            project_id: r.project_id,
            environment_id: r.environment_id,
            name: r.name,
            enabled: r.enabled,
            steps: r.steps,
            generate_docs: r.generate_docs,
            defer_to: match (r.defer_environment_id, r.defer_job_id) {
                (Some(id), _) => Some(DbtDeferTo::Environment { id }),
                (_, Some(id)) => Some(DbtDeferTo::Job { id }),
                _ => None,
            },
            timeout_s: r.timeout_s,
            schedule: match (r.schedule_cron, r.schedule_timezone) {
                (Some(cron), Some(timezone)) => Some(DbtJobSchedule { cron, timezone }),
                _ => None,
            },
            api_trigger: r.api_trigger,
            on_overlap: if r.on_overlap == "queue" {
                DbtOverlap::Queue
            } else {
                DbtOverlap::Skip
            },
            notifications: serde_json::from_value(r.notifications).unwrap_or_default(),
            last_run: r.last_run_id.map(|id| egret_dbt_api::DbtJobLastRun {
                id,
                status: crate::run_store::parse_status(r.last_run_status.as_deref().unwrap_or("")),
                finished_at: r.last_run_finished_at,
            }),
            next_run_at: next,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}
