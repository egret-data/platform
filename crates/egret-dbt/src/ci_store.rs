//! CI runs of change requests: settings, the queue, runs with their checks, artifacts and the
//! commit-status outbox. The runner (`ci.rs`) drives what this stores.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::*;
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

use crate::ci_guard::ci_schema_name;
use crate::error::DbtHttpError;

fn internal(e: sqlx::Error) -> Error {
    tracing::error!(error = %e, "ci store: database error");
    Error::Internal(e.into())
}

/// The five built-in checks, in the order they run.
pub const CHECKS: [&str; 6] = [
    "parse",
    "lint",
    "impact",
    "slim-build",
    "tests",
    "data-diff",
];

#[derive(Clone)]
pub struct CiRepo {
    db: Db,
}

impl CiRepo {
    /// The pool, for the plan and preview reads.
    pub fn pool(&self) -> &sqlx::PgPool {
        &self.db.pool
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct SettingsRow {
    pub environment_id: Option<Uuid>,
    pub defer_environment_id: Option<Uuid>,
    pub no_baseline: String,
    pub vars: serde_json::Value,
    pub max_concurrent: i32,
    pub stale_days: i32,
}

impl SettingsRow {
    pub fn defaults(stale_days: i32) -> Self {
        Self {
            environment_id: None,
            defer_environment_id: None,
            no_baseline: "skip".into(),
            vars: serde_json::json!({}),
            max_concurrent: 2,
            stale_days,
        }
    }

    pub fn dto(&self) -> DbtCiSettings {
        DbtCiSettings {
            environment_id: self.environment_id,
            defer_environment_id: self.defer_environment_id,
            no_baseline: if self.no_baseline == "full" {
                DbtCiNoBaseline::Full
            } else {
                DbtCiNoBaseline::Skip
            },
            vars: serde_json::from_value::<BTreeMap<String, String>>(self.vars.clone())
                .unwrap_or_default(),
            max_concurrent: self.max_concurrent,
            stale_days: self.stale_days,
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct RunRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub cr_id: Uuid,
    pub number: i32,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub trigger: String,
    pub status: String,
    pub environment_id: Option<Uuid>,
    pub schema_name: String,
    pub baseline_release_id: Option<Uuid>,
    pub baseline_label: Option<String>,
    pub status_publish: String,
    pub error: Option<String>,
    pub cancel_requested: bool,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct CheckRow {
    pub name: String,
    pub status: String,
    pub summary: Option<String>,
    pub counts: Option<serde_json::Value>,
    pub has_log: bool,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

const RUN_SELECT: &str = "SELECT r.id, r.project_id, r.cr_id, cr.number, r.head_sha, r.base_sha, \
    r.trigger, r.status, r.environment_id, r.schema_name, r.baseline_release_id, \
    CASE WHEN rel.id IS NULL THEN NULL ELSE 'Release ' || rel.number END AS baseline_label, \
    r.status_publish, r.error, r.cancel_requested, r.queued_at, r.started_at, r.finished_at \
    FROM dbt.ci_runs r JOIN dbt.change_requests cr ON cr.id = r.cr_id \
    LEFT JOIN dbt.releases rel ON rel.id = r.baseline_release_id";

fn trigger_of(s: &str) -> DbtCiTrigger {
    match s {
        "webhook" => DbtCiTrigger::Webhook,
        "push" => DbtCiTrigger::Push,
        "rerun" => DbtCiTrigger::Rerun,
        "reconcile" => DbtCiTrigger::Reconcile,
        _ => DbtCiTrigger::Manual,
    }
}

fn run_status(s: &str) -> DbtCiRunStatus {
    match s {
        "running" => DbtCiRunStatus::Running,
        "passed" => DbtCiRunStatus::Passed,
        "failed" => DbtCiRunStatus::Failed,
        "errored" => DbtCiRunStatus::Errored,
        "cancelled" => DbtCiRunStatus::Cancelled,
        "superseded" => DbtCiRunStatus::Superseded,
        _ => DbtCiRunStatus::Queued,
    }
}

fn check_status(s: &str) -> DbtCheckStatus {
    match s {
        "running" => DbtCheckStatus::Running,
        "passed" => DbtCheckStatus::Passed,
        "failed" => DbtCheckStatus::Failed,
        "skipped" => DbtCheckStatus::Skipped,
        "errored" => DbtCheckStatus::Errored,
        "cancelled" => DbtCheckStatus::Cancelled,
        _ => DbtCheckStatus::Queued,
    }
}

pub fn run_dto(ws_prefix: &str, r: RunRow, checks: Vec<CheckRow>) -> DbtCiRunDto {
    DbtCiRunDto {
        id: r.id,
        change_request: r.number,
        head_sha: r.head_sha,
        base_sha: r.base_sha,
        trigger: trigger_of(&r.trigger),
        status: run_status(&r.status),
        queued_at: r.queued_at,
        started_at: r.started_at,
        finished_at: r.finished_at,
        schema: r.schema_name,
        baseline: match (r.baseline_release_id, r.baseline_label) {
            (Some(release_id), Some(release_label)) => Some(DbtCiBaseline {
                release_id,
                release_label,
            }),
            _ => None,
        },
        checks: checks
            .into_iter()
            .map(|c| DbtCiCheckDto {
                dag_check_id: None,
                log_url: c.has_log.then(|| {
                    format!(
                        "{ws_prefix}/dbt/projects/{}/change-requests/{}/ci-runs/{}/checks/{}/log",
                        r.project_id, r.number, r.id, c.name
                    )
                }),
                name: c.name,
                status: check_status(&c.status),
                started_at: c.started_at,
                finished_at: c.finished_at,
                summary: c.summary,
                counts: c
                    .counts
                    .and_then(|v| serde_json::from_value::<DbtCheckCounts>(v).ok()),
            })
            .collect(),
        status_publish: match r.status_publish.as_str() {
            "ok" => DbtStatusPublishState::Ok,
            "failed" => DbtStatusPublishState::Failed,
            _ => DbtStatusPublishState::Pending,
        },
        error: r.error,
    }
}

impl CiRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn settings(&self, project: Uuid, default_stale: i32) -> Result<SettingsRow> {
        let row: Option<SettingsRow> = sqlx::query_as(
            "SELECT environment_id, defer_environment_id, no_baseline, vars, max_concurrent, \
             stale_days FROM dbt.ci_settings WHERE project_id = $1",
        )
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(row.unwrap_or_else(|| SettingsRow::defaults(default_stale)))
    }

    /// Both environments must belong to the project; the CI one needs a run-as principal.
    pub async fn put_settings(&self, ws: Uuid, project: Uuid, s: &DbtCiSettings) -> Result<()> {
        if !(1..=10).contains(&s.max_concurrent) {
            return Err(Error::InvalidInput(
                "max_concurrent must be between 1 and 10".into(),
            ));
        }
        if !(1..=365).contains(&s.stale_days) {
            return Err(Error::InvalidInput(
                "stale_days must be between 1 and 365".into(),
            ));
        }
        let owned: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM dbt.projects WHERE id = $1 AND workspace_id = $2")
                .bind(project)
                .bind(ws)
                .fetch_optional(&self.db.pool)
                .await
                .map_err(internal)?;
        if owned.is_none() {
            return Err(Error::NotFound("dbt project".into()));
        }
        for env in [s.environment_id, s.defer_environment_id]
            .into_iter()
            .flatten()
        {
            let ok: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM dbt.environments WHERE id = $1 AND project_id = $2)",
            )
            .bind(env)
            .bind(project)
            .fetch_one(&self.db.pool)
            .await
            .map_err(internal)?;
            if !ok {
                return Err(Error::InvalidInput(
                    "the environment does not belong to this project".into(),
                ));
            }
        }
        let vars = serde_json::to_value(&s.vars).unwrap_or_default();
        sqlx::query(
            "INSERT INTO dbt.ci_settings (project_id, environment_id, defer_environment_id, \
             no_baseline, vars, max_concurrent, stale_days) VALUES ($1,$2,$3,$4,$5,$6,$7) \
             ON CONFLICT (project_id) DO UPDATE SET environment_id = $2, defer_environment_id = $3, \
             no_baseline = $4, vars = $5, max_concurrent = $6, stale_days = $7, updated_at = now()",
        )
        .bind(project)
        .bind(s.environment_id)
        .bind(s.defer_environment_id)
        .bind(match s.no_baseline {
            DbtCiNoBaseline::Full => "full",
            DbtCiNoBaseline::Skip => "skip",
        })
        .bind(vars)
        .bind(s.max_concurrent)
        .bind(s.stale_days)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Queue a run for the change request's current head. Runs of older heads that are still
    /// queued are superseded and running ones are asked to stop: a newer commit replaces them.
    /// `ci_not_configured` without a CI environment, `ci_in_progress` when this head is already
    /// queued or running.
    pub async fn enqueue(
        &self,
        project: Uuid,
        number: i32,
        trigger: &str,
        default_stale: i32,
    ) -> std::result::Result<RunRow, crate::error::DbtApiError> {
        let settings = self.settings(project, default_stale).await?;
        let Some(env) = settings.environment_id else {
            return Err(egret_core::http::ApiError::Domain(
                DbtHttpError::CiNotConfigured,
            ));
        };
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let cr: Option<(Uuid, String, Option<String>, String)> = sqlx::query_as(
            "SELECT id, head_sha, base_sha, status FROM dbt.change_requests \
             WHERE project_id = $1 AND number = $2 FOR UPDATE",
        )
        .bind(project)
        .bind(number)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some((cr_id, head, base, status)) = cr else {
            return Err(egret_core::http::ApiError::Domain(
                DbtHttpError::ChangeRequestNotFound,
            ));
        };
        if status != "open" {
            return Err(Error::InvalidInput("the pull request is not open".into()).into());
        }
        sqlx::query(
            "UPDATE dbt.ci_runs SET status = 'superseded', finished_at = now() \
             WHERE cr_id = $1 AND head_sha <> $2 AND status = 'queued'",
        )
        .bind(cr_id)
        .bind(&head)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.ci_runs SET cancel_requested = true \
             WHERE cr_id = $1 AND head_sha <> $2 AND status = 'running'",
        )
        .bind(cr_id)
        .bind(&head)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        let id: std::result::Result<Uuid, sqlx::Error> = sqlx::query_scalar(
            "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, base_sha, trigger, environment_id, \
             schema_name) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
        )
        .bind(project)
        .bind(cr_id)
        .bind(&head)
        .bind(&base)
        .bind(trigger)
        .bind(env)
        .bind(ci_schema_name(project, number))
        .fetch_one(&mut *tx)
        .await;
        let id = match id {
            Ok(id) => id,
            Err(sqlx::Error::Database(d)) if d.is_unique_violation() => {
                return Err(egret_core::http::ApiError::Domain(
                    DbtHttpError::CiInProgress,
                ))
            }
            Err(e) => return Err(internal(e).into()),
        };
        for c in CHECKS {
            sqlx::query("INSERT INTO dbt.ci_checks (run_id, name) VALUES ($1, $2)")
                .bind(id)
                .bind(c)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        // The custom checks of the policy in force now: the run keeps them (and their command)
        // even if `egret.yml` changes before it ends.
        let doc: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT doc FROM dbt.project_policy WHERE project_id = $1")
                .bind(project)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal)?;
        let custom: Vec<DbtCustomCheck> = doc
            .and_then(|d| d.pointer("/checks/custom").cloned())
            .and_then(|c| serde_json::from_value(c).ok())
            .unwrap_or_default();
        for c in custom {
            sqlx::query(
                "INSERT INTO dbt.ci_checks (run_id, name, kind, command, timeout_s, needs_engine) \
                 VALUES ($1, $2, 'custom', $3, $4, $5)",
            )
            .bind(id)
            .bind(&c.name)
            .bind(&c.run)
            .bind(c.timeout_s)
            .bind(c.needs_engine)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(self.run(project, number, id).await?.expect("just inserted"))
    }

    pub async fn run(&self, project: Uuid, number: i32, id: Uuid) -> Result<Option<RunRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{RUN_SELECT} WHERE r.id = $1 AND r.project_id = $2 AND cr.number = $3"
        )))
        .bind(id)
        .bind(project)
        .bind(number)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn checks(&self, run: Uuid) -> Result<Vec<CheckRow>> {
        sqlx::query_as(
            "SELECT name, status, summary, counts, (log IS NOT NULL) AS has_log, started_at, \
             finished_at FROM dbt.ci_checks WHERE run_id = $1 \
             ORDER BY COALESCE(array_position(ARRAY['parse','lint','impact','slim-build','tests'], name), 99), name",
        )
        .bind(run)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Newest first; `(queued_at, id)` cursor.
    pub async fn list(
        &self,
        project: Uuid,
        number: i32,
        limit: i64,
        after: Option<(DateTime<Utc>, Uuid)>,
    ) -> Result<Vec<RunRow>> {
        let (at, id) = after.unwrap_or((DateTime::<Utc>::MAX_UTC, Uuid::max()));
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{RUN_SELECT} WHERE r.project_id = $1 AND cr.number = $2 \
             AND (r.queued_at, r.id) < ($3, $4) ORDER BY r.queued_at DESC, r.id DESC LIMIT $5"
        )))
        .bind(project)
        .bind(number)
        .bind(at)
        .bind(id)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Cancel a queued run at once, ask a running one to stop. `false` when it already ended.
    pub async fn cancel(&self, run: Uuid) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE dbt.ci_runs SET \
               status = CASE WHEN status = 'queued' THEN 'cancelled' ELSE status END, \
               finished_at = CASE WHEN status = 'queued' THEN now() ELSE finished_at END, \
               cancel_requested = true \
             WHERE id = $1 AND status IN ('queued','running')",
        )
        .bind(run)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.rows_affected() > 0)
    }

    pub async fn check_log(&self, run: Uuid, check: &str) -> Result<Option<String>> {
        let row: Option<Option<String>> =
            sqlx::query_scalar("SELECT log FROM dbt.ci_checks WHERE run_id = $1 AND name = $2")
                .bind(run)
                .bind(check)
                .fetch_optional(&self.db.pool)
                .await
                .map_err(internal)?;
        Ok(row.flatten())
    }
}
