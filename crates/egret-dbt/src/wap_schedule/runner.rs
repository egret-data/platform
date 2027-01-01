//! The one small loop of the scheduled rerun. Claims due rows with `FOR UPDATE SKIP LOCKED`,
//! checks every rule at each run, starts the existing redeploy action, and reconciles finished
//! deployments (failure mail once, failure streak, success reset).

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::{json, Value};
use sqlx::FromRow;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::DbtHttpError;
use crate::release_store::{self, AuditNote};
use crate::wap_schedule::next_after;
use crate::wap_schedule::store::{self, ScheduleRow};

/// Emails the owner of the schedule once when a run's build or audit fails.
#[async_trait::async_trait]
pub trait WapScheduleNotifier: Send + Sync {
    async fn rerun_failed(
        &self,
        workspace: Uuid,
        owner: Uuid,
        environment: Uuid,
        name: &str,
        reason: &str,
    ) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy)]
pub struct RunnerOptions {
    pub tick: Duration,
    /// A run due longer ago than this after downtime is skipped, not run late.
    pub max_late: Duration,
    pub lease: Duration,
    pub concurrency: usize,
    /// Only claim and reconcile schedules of this workspace; `None` is every workspace (the
    /// server's normal loop; a test names its fixture's workspace so parallel tests do not
    /// take each other's due rows).
    pub only_workspace: Option<Uuid>,
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            max_late: Duration::from_secs(30 * 60),
            lease: Duration::from_secs(120),
            concurrency: 4,
            only_workspace: None,
        }
    }
}

#[derive(Clone)]
pub struct Runner {
    db: Db,
    pdp: Arc<dyn egret_core::authz::Pdp>,
    notifier: Option<Arc<dyn WapScheduleNotifier>>,
    audit: Option<egret_audit::AuditSink>,
    opts: RunnerOptions,
}

impl Runner {
    pub fn new(
        db: Db,
        pdp: Arc<dyn egret_core::authz::Pdp>,
        notifier: Option<Arc<dyn WapScheduleNotifier>>,
        audit: Option<egret_audit::AuditSink>,
        opts: RunnerOptions,
    ) -> Self {
        Self {
            db,
            pdp,
            notifier,
            audit,
            opts,
        }
    }

    pub fn options(&self) -> RunnerOptions {
        self.opts
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TickStats {
    pub started: usize,
    pub skipped: usize,
    pub refused: usize,
    pub waiting: usize,
    pub paused: usize,
    pub failed: usize,
    pub ok: usize,
    pub mailed: usize,
}

#[derive(Debug, Clone, FromRow)]
struct Claim {
    environment_id: Uuid,
    claim_token: Uuid,
    due_at: chrono::DateTime<chrono::Utc>,
    #[allow(dead_code)]
    now: chrono::DateTime<chrono::Utc>,
}

enum Outcome {
    Started,
    Skipped,
    Refused,
    Waiting,
    Paused,
}

fn emit_system(audit: &Option<egret_audit::AuditSink>, ws: Uuid, notes: Vec<AuditNote>) {
    let Some(sink) = audit else { return };
    for n in notes {
        sink.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: Some(ws),
            action: n.action.into(),
            resource_type: n.resource_type.into(),
            resource_id: Some(n.id.to_string()),
            detail: n.detail,
        });
    }
}

/// Start the loop; it runs until `cancel` is cancelled.
pub fn spawn(runner: Runner, cancel: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(runner.opts.tick);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    let _ = tick_once(&runner).await;
                }
            }
        }
    })
}

/// One pass of the loop (tests and the real loop call this): reconcile finished deployments,
/// then claim and process due schedules.
pub async fn tick_once(runner: &Runner) -> TickStats {
    let mut stats = TickStats::default();
    match reconcile_due(runner, &mut stats).await {
        Ok(()) => {}
        Err(e) => tracing::warn!(error = %e, "redeploy schedule: reconcile failed"),
    }
    let claims = match claim_due(
        &runner.db,
        runner.opts.concurrency as i64,
        runner.opts.lease,
        runner.opts.only_workspace,
    )
    .await
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "redeploy schedule: claim failed");
            return stats;
        }
    };
    for claim in claims {
        let env = claim.environment_id;
        let token = claim.claim_token;
        match process_claim(runner, &claim).await {
            Ok(o) => match o {
                Outcome::Started => stats.started += 1,
                Outcome::Skipped => stats.skipped += 1,
                Outcome::Refused => stats.refused += 1,
                Outcome::Waiting => stats.waiting += 1,
                Outcome::Paused => stats.paused += 1,
            },
            Err(e) => {
                tracing::warn!(environment = %env, error = %e, "redeploy schedule: a claimed run failed to process");
                let _ = sqlx::query(
                    "UPDATE dbt.redeploy_schedules SET claim_token = NULL, lease_until = NULL \
                     WHERE environment_id = $1 AND claim_token = $2",
                )
                .bind(env)
                .bind(token)
                .execute(&runner.db.pool)
                .await;
            }
        }
    }
    stats
}

async fn claim_due(
    db: &Db,
    limit: i64,
    lease: Duration,
    only_workspace: Option<Uuid>,
) -> Result<Vec<Claim>, sqlx::Error> {
    sqlx::query_as(
        "UPDATE dbt.redeploy_schedules \
            SET claim_token = gen_random_uuid(), \
                lease_until = now() + make_interval(secs => $2) \
          WHERE environment_id IN ( \
            SELECT s.environment_id FROM dbt.redeploy_schedules s \
              JOIN dbt.environments e ON e.id = s.environment_id \
              JOIN dbt.projects p ON p.id = e.project_id \
              JOIN workspaces w ON w.id = p.workspace_id AND w.status = 'active' \
             WHERE s.enabled AND s.paused_reason IS NULL \
               AND s.next_run_at IS NOT NULL AND s.next_run_at <= now() \
               AND (s.claim_token IS NULL OR s.lease_until <= now()) \
               AND ($3::uuid IS NULL OR p.workspace_id = $3) \
             ORDER BY s.next_run_at \
             FOR UPDATE OF s SKIP LOCKED \
             LIMIT $1 \
          ) \
         RETURNING environment_id, claim_token, next_run_at AS due_at, now()",
    )
    .bind(limit)
    .bind(lease.as_secs_f64())
    .bind(only_workspace)
    .fetch_all(&db.pool)
    .await
}

async fn process_claim(runner: &Runner, claim: &Claim) -> Result<Outcome, String> {
    let db = &runner.db;
    let env = claim.environment_id;
    let mut tx = db.pool.begin().await.map_err(|e| format!("begin: {e}"))?;
    let (ws, project): (Uuid, Uuid) = sqlx::query_as(
        "SELECT p.workspace_id, e.project_id FROM dbt.redeploy_schedules s \
           JOIN dbt.environments e ON e.id = s.environment_id \
           JOIN dbt.projects p ON p.id = e.project_id \
          WHERE s.environment_id = $1",
    )
    .bind(env)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| format!("load schedule: {e}"))?
    .ok_or_else(|| "the schedule disappeared".to_string())?;
    release_store::lock_project(&mut tx, ws, project)
        .await
        .map_err(|e| format!("lock project: {e:?}"))?;
    let Some(row) = store::load_row_for_update(&mut tx, env)
        .await
        .map_err(|e| format!("lock schedule: {e:?}"))?
    else {
        return Ok(Outcome::Skipped);
    };
    let valid_claim = row.claim_token == Some(claim.claim_token)
        && row.lease_until.is_some_and(|until| until > Utc::now());
    if !valid_claim {
        tx.rollback().await.ok();
        return Ok(Outcome::Skipped);
    }
    // An edit or an approval after the claim moves the next run; the claimed one is gone.
    if !row.enabled || row.paused_reason.is_some() || row.next_run_at != Some(claim.due_at) {
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET claim_token = NULL, lease_until = NULL \
             WHERE environment_id = $1 AND claim_token = $2",
        )
        .bind(env)
        .bind(claim.claim_token)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("clear claim: {e}"))?;
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        return Ok(Outcome::Skipped);
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("now: {e}"))?;
    let facts: (String, Option<Uuid>, Value, Value) = sqlx::query_as(
        "SELECT e.name, e.release_id, e.promotion_policy, e.wap FROM dbt.environments e \
          WHERE e.id = $1 AND e.project_id = $2",
    )
    .bind(env)
    .bind(project)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| format!("environment: {e}"))?;
    let (name, release_id, policy_v, wap_v) = facts;
    let policy = release_store::parse_policy(policy_v);
    let wap = crate::wap::wap_state(&wap_v);
    let mut notes: Vec<AuditNote> = Vec::new();

    // The `dbt` switch: off, the tick is passed over and nothing is caught up later.
    let on = crate::switch::is_on(db, ws)
        .await
        .map_err(|e| format!("dbt switch: {e}"))?;
    if !on {
        let next =
            next_after(&row.cron, &row.timezone, now).map_err(|e| format!("next fire: {e}"))?;
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET next_run_at = $2, claim_token = NULL, \
                lease_until = NULL, updated_at = now() \
              WHERE environment_id = $1 AND claim_token = $3",
        )
        .bind(env)
        .bind(next)
        .bind(claim.claim_token)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("pass over: {e}"))?;
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        return Ok(Outcome::Skipped);
    }

    // Rule 3: the owner's right to deploy here, checked at every run.
    let owner = row.owner_id;
    let owner_ok = store::owner_can_deploy(db, &*runner.pdp, ws, env, owner).await?;
    if !owner_ok {
        let reason = "Paused: the owner can no longer deploy to this environment. Somebody who may deploy can take it over.";
        store::pause_row(&mut tx, env, reason)
            .await
            .map_err(|e| format!("pause: {e:?}"))?;
        notes.push(store::pause_note(env, project, &name, owner, reason));
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        emit_system(&runner.audit, ws, notes);
        return Ok(Outcome::Paused);
    }

    // Rule 4: a run more than 30 minutes late after downtime is skipped.
    let late = chrono::Duration::from_std(runner.opts.max_late).unwrap_or(chrono::Duration::MAX);
    if now.signed_duration_since(claim.due_at) > late {
        let next =
            next_after(&row.cron, &row.timezone, now).map_err(|e| format!("next fire: {e}"))?;
        record_result(
            &mut tx,
            env,
            next,
            "skipped",
            Some("Skipped: it was more than 30 minutes late after downtime."),
            &claim.claim_token,
        )
        .await?;
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        return Ok(Outcome::Skipped);
    }

    let refuse = |msg: &str| (msg.to_string(), needs_next(&row, now));
    // Rule 2: gate requirements, as for a deployment by hand.
    let refusal = if !wap.enabled {
        Some(refuse(
            "Refused: this environment does not use safe publish.",
        ))
    } else if wap.enabled && !wap.adopted {
        Some(refuse(
            "Refused: this environment's tables are not adopted for safe publish yet. Run it once by hand to adopt them.",
        ))
    } else if release_id.is_none() {
        Some(refuse("Refused: the environment has no current release."))
    } else if engine_is_starrocks(&mut tx, project)
        .await
        .map_err(|e| format!("engine: {e}"))?
    {
        Some(refuse(
            "Refused: safe publish is not available on this project's engine.",
        ))
    } else if release_store::in_freeze(&policy, now) {
        Some(refuse("Refused: the environment is in a freeze window."))
    } else {
        None
    };
    if let Some((msg, next)) = refusal {
        record_result(
            &mut tx,
            env,
            next?,
            "refused",
            Some(&msg),
            &claim.claim_token,
        )
        .await?;
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        return Ok(Outcome::Refused);
    }

    // Rule 1: an approval that no longer holds lapses; runs wait ("Needs approval again").
    let required = policy.required_approvals;
    let valid = row.approval_valid(required, release_id);
    if required > 0 && !valid {
        store::lapse_on_run(
            &mut tx,
            project,
            env,
            &row,
            "release_or_policy_changed",
            &mut notes,
        )
        .await
        .map_err(|e| format!("lapse: {e:?}"))?;
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET next_run_at = NULL, claim_token = NULL, \
                lease_until = NULL, updated_at = now() \
              WHERE environment_id = $1",
        )
        .bind(env)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("wait: {e}"))?;
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        emit_system(&runner.audit, ws, notes);
        return Ok(Outcome::Waiting);
    }

    // Rule 4: one open deployment for each environment; a due run is skipped, not queued.
    let open: Option<String> = sqlx::query_scalar(
        "SELECT status FROM dbt.deployments WHERE environment_id = $1 \
          AND status IN ('pending_approval','approved','deploying') \
          ORDER BY requested_at DESC LIMIT 1",
    )
    .bind(env)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| format!("open deployment: {e}"))?;
    if let Some(status) = open {
        let why = format!(
            "Skipped: another deployment is {} in this environment.",
            match status.as_str() {
                "deploying" => "running",
                "pending_approval" => "waiting for approval",
                _ => "approved and waiting to start",
            }
        );
        let next =
            next_after(&row.cron, &row.timezone, now).map_err(|e| format!("next fire: {e}"))?;
        record_result(
            &mut tx,
            env,
            next,
            "skipped",
            Some(&why),
            &claim.claim_token,
        )
        .await?;
        tx.commit().await.map_err(|e| format!("commit: {e}"))?;
        return Ok(Outcome::Skipped);
    }

    let release = release_id.expect("checked above");
    let cur = release_store::env_lite(&mut tx, project, env)
        .await
        .map_err(|e| format!("environment: {e:?}"))?;
    let (deployment_note, approved_by) = run_note(&mut tx, &row, required).await?;
    let mut dnotes = Vec::new();
    let created = release_store::insert_request(
        &mut tx,
        project,
        &cur,
        release,
        DbtDeploymentKind::Redeploy,
        Some(&deployment_note),
        owner,
        None,
        true,
        &mut dnotes,
    )
    .await;
    let (dep, ready) = match created {
        Ok(v) => v,
        Err(e) => {
            let (status, msg) = refusal_of(&e);
            drop(dnotes);
            let next =
                next_after(&row.cron, &row.timezone, now).map_err(|e| format!("next fire: {e}"))?;
            record_result(&mut tx, env, next, status, Some(&msg), &claim.claim_token).await?;
            tx.commit().await.map_err(|e| format!("commit: {e}"))?;
            return Ok(if status == "refused" {
                Outcome::Refused
            } else {
                Outcome::Skipped
            });
        }
    };
    if let Some(r) = ready {
        release_store::activate(&mut tx, project, &r, &mut Vec::new(), &mut dnotes)
            .await
            .map_err(|e| format!("activate: {e:?}"))?;
    }
    let next = next_after(&row.cron, &row.timezone, now).map_err(|e| format!("next fire: {e}"))?;
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET next_run_at = $2, last_deployment_id = $3, \
            last_run_at = $4, last_status = 'running', last_message = NULL, \
            failure_notified = false, claim_token = NULL, lease_until = NULL, \
            updated_at = now() \
          WHERE environment_id = $1",
    )
    .bind(env)
    .bind(next)
    .bind(dep)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("record run: {e}"))?;
    notes.append(&mut dnotes);
    notes.push(AuditNote {
        action: "dbt_redeploy_schedule:run",
        resource_type: "dbt_environment",
        id: env,
        detail: json!({"project_id": project, "environment": name, "deployment_id": dep,
                       "release_id": release, "next_run_at": next, "approved_by": approved_by}),
    });
    tx.commit().await.map_err(|e| format!("commit: {e}"))?;
    emit_system(&runner.audit, ws, notes);
    Ok(Outcome::Started)
}

fn needs_next(row: &ScheduleRow, now: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    next_after(&row.cron, &row.timezone, now)
}

async fn record_result(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    env: Uuid,
    next: DateTime<Utc>,
    status: &str,
    message: Option<&str>,
    token: &Uuid,
) -> Result<(), String> {
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET next_run_at = $2, last_run_at = now(), \
            last_status = CASE WHEN $3 IN ('skipped','refused') AND EXISTS ( \
                SELECT 1 FROM dbt.deployments d \
                 WHERE d.id = dbt.redeploy_schedules.last_deployment_id \
                   AND d.status IN ('pending_approval','approved','deploying')) \
              THEN 'running' ELSE $3 END, \
            last_message = $4, failure_notified = false, \
            claim_token = NULL, lease_until = NULL, updated_at = now() \
          WHERE environment_id = $1 AND claim_token = $5",
    )
    .bind(env)
    .bind(next)
    .bind(status)
    .bind(message)
    .bind(token)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("record result: {e}"))?;
    Ok(())
}

fn refusal_of(e: &ApiError<DbtHttpError>) -> (&'static str, String) {
    match e {
        ApiError::Domain(DbtHttpError::DeployInProgress) => (
            "skipped",
            "Skipped: another deployment is open in this environment.".to_string(),
        ),
        ApiError::Domain(DbtHttpError::FreezeWindow) => (
            "refused",
            "Refused: the environment is in a freeze window.".to_string(),
        ),
        ApiError::Domain(DbtHttpError::WapAdoptionRequired) => (
            "refused",
            "Refused: this environment's tables are not adopted for safe publish yet. Run it once by hand to adopt them.".to_string(),
        ),
        ApiError::Domain(DbtHttpError::WapNotEnabled) => (
            "refused",
            "Refused: this environment does not use safe publish.".to_string(),
        ),
        ApiError::Domain(DbtHttpError::WapNoCurrentRelease) => (
            "refused",
            "Refused: the environment has no current release.".to_string(),
        ),
        ApiError::Domain(DbtHttpError::WapUnsupportedEngine) => (
            "refused",
            "Refused: safe publish is not available on this project's engine.".to_string(),
        ),
        other => (
            "refused",
            format!("Refused: the run could not be started ({other:?})."),
        ),
    }
}

/// What the deployment's history says about the approval the run stands on.
async fn run_note(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &ScheduleRow,
    required: i32,
) -> Result<(String, Vec<Uuid>), String> {
    if required <= 0 {
        return Ok((
            "Scheduled run. No approval is required.".to_string(),
            Vec::new(),
        ));
    }
    let entries = row.approvals.as_array().cloned().unwrap_or_default();
    let ids: Vec<Uuid> = entries
        .iter()
        .filter_map(|a| a.get("user_id")?.as_str()?.parse().ok())
        .collect();
    let day = entries
        .iter()
        .filter_map(|a| DateTime::parse_from_rfc3339(a.get("at")?.as_str()?).ok())
        .max()
        .map(|at| at.with_timezone(&Utc).format("%Y-%m-%d").to_string());
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT COALESCE(NULLIF(name, ''), email::text) FROM users WHERE id = ANY($1) ORDER BY 1",
    )
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("approvers: {e}"))?;
    let by = match names.is_empty() {
        true => "people no longer listed".to_string(),
        false => names.join(", "),
    };
    let on = day.map(|d| format!(" on {d} (UTC)")).unwrap_or_default();
    Ok((
        format!("Scheduled run. Schedule approved by {by}{on}."),
        ids,
    ))
}

async fn engine_is_starrocks(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project: Uuid,
) -> Result<bool, sqlx::Error> {
    let engine: Option<String> = sqlx::query_scalar(
        "SELECT d.engine FROM dbt.projects p \
           JOIN query.databases d ON d.id = p.engine_database_id WHERE p.id = $1",
    )
    .bind(project)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    Ok(engine.is_some_and(|e| crate::engine::Adapter::of(&e) == crate::engine::Adapter::StarRocks))
}

fn failed_reason(error: Option<&str>, phase: Option<&str>) -> String {
    match error {
        Some("audit_failed") => "The audit failed; readers kept the previous data.".to_string(),
        Some("build_failed") => "The build failed; readers kept the previous data.".to_string(),
        Some("worker_lost") => {
            "The worker stopped before finishing; readers kept the previous data.".to_string()
        }
        Some("grant_failed") | Some("grant_not_effective") => {
            "Granting access to the build schema failed; readers kept the previous data."
                .to_string()
        }
        Some("publish_failed") => {
            "Publishing the views failed; readers kept the previous data.".to_string()
        }
        Some("bad_schema") | Some("bad_model") | Some("no_schemas") => {
            "The build could not start; readers kept the previous data.".to_string()
        }
        Some(other) if !other.is_empty() => {
            format!("The run failed ({other}); readers kept the previous data.")
        }
        _ => format!(
            "The run failed in {}; readers kept the previous data.",
            phase.unwrap_or("the build")
        ),
    }
}

struct Mail {
    workspace: Uuid,
    owner: Uuid,
    env: Uuid,
    name: String,
    reason: String,
}

async fn reconcile_due(runner: &Runner, stats: &mut TickStats) -> Result<(), String> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.environment_id FROM dbt.redeploy_schedules s \
           JOIN dbt.deployments d ON d.id = s.last_deployment_id \
           JOIN dbt.projects p ON p.id = d.project_id \
          WHERE s.last_status = 'running' \
            AND d.status IN ('active','failed','cancelled','rejected','superseded') \
            AND ($1::uuid IS NULL OR p.workspace_id = $1) \
          ORDER BY d.finished_at NULLS LAST LIMIT 50",
    )
    .bind(runner.opts.only_workspace)
    .fetch_all(&runner.db.pool)
    .await
    .map_err(|e| e.to_string())?;
    for env in ids {
        let Some(mail) = reconcile_one(runner, env, stats).await? else {
            continue;
        };
        let Some(notifier) = runner.notifier.as_ref() else {
            continue;
        };
        match notifier
            .rerun_failed(
                mail.workspace,
                mail.owner,
                mail.env,
                &mail.name,
                &mail.reason,
            )
            .await
        {
            Ok(()) => stats.mailed += 1,
            Err(kind) => tracing::warn!(
                environment = %env,
                kind = %kind,
                "redeploy schedule: the failure mail could not be sent"
            ),
        }
    }
    Ok(())
}

async fn reconcile_one(
    runner: &Runner,
    env: Uuid,
    stats: &mut TickStats,
) -> Result<Option<Mail>, String> {
    let db = &runner.db;
    let mut tx = db.pool.begin().await.map_err(|e| e.to_string())?;
    let q = format!(
        "SELECT {} FROM dbt.redeploy_schedules WHERE environment_id = $1 \
          AND last_status = 'running' FOR UPDATE SKIP LOCKED",
        store::ROW_COLS
    );
    let row: Option<ScheduleRow> = sqlx::query_as(sqlx::AssertSqlSafe(q))
        .bind(env)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    let Some(row) = row else {
        tx.rollback().await.ok();
        return Ok(None);
    };
    let Some(dep) = row.last_deployment_id else {
        tx.rollback().await.ok();
        return Ok(None);
    };
    #[derive(FromRow)]
    struct DepRow {
        status: String,
        error: Option<String>,
        failed_phase: Option<String>,
        views_left: bool,
        workspace_id: Uuid,
        project_id: Uuid,
        name: String,
    }
    let Some(dep_row) = sqlx::query_as::<_, DepRow>(
        "SELECT d.status, d.error, d.failed_phase, \
                COALESCE(d.wap->'events' @> '[{\"kind\":\"revert_failed\"}]', false) AS views_left, \
                p.workspace_id, e.project_id, e.name \
           FROM dbt.deployments d \
           JOIN dbt.environments e ON e.id = d.environment_id \
           JOIN dbt.projects p ON p.id = d.project_id \
          WHERE d.id = $1",
    )
    .bind(dep)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    else {
        tx.rollback().await.ok();
        return Ok(None);
    };
    let DepRow {
        status,
        error,
        failed_phase: phase,
        views_left,
        workspace_id: ws,
        project_id: project,
        name,
    } = dep_row;
    let mut mail = None;
    match status.as_str() {
        "active" => {
            sqlx::query(
                "UPDATE dbt.redeploy_schedules SET last_status = 'ok', last_message = NULL, \
                    consecutive_failures = 0, failure_notified = false, updated_at = now() \
                  WHERE environment_id = $1",
            )
            .bind(env)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            stats.ok += 1;
        }
        "failed" => {
            let reason = match views_left {
                true => "Publishing the views failed and not every view could be put back; open the deployment."
                    .to_string(),
                false => failed_reason(error.as_deref(), phase.as_deref()),
            };
            let notify = !row.failure_notified && row.owner_id.is_some();
            sqlx::query(
                "UPDATE dbt.redeploy_schedules SET last_status = 'failed', last_message = $2, \
                    consecutive_failures = consecutive_failures + 1, \
                    failure_notified = true, updated_at = now() \
                  WHERE environment_id = $1",
            )
            .bind(env)
            .bind(&reason)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            stats.failed += 1;
            if notify {
                mail = row.owner_id.map(|owner| Mail {
                    workspace: ws,
                    owner,
                    env,
                    name: name.clone(),
                    reason: reason.clone(),
                });
            }
            if let Some(sink) = &runner.audit {
                sink.emit(egret_audit::AuditEvent::Mutation {
                    actor: None,
                    impersonator: None,
                    workspace_id: Some(ws),
                    action: "dbt_redeploy_schedule:failed".into(),
                    resource_type: "dbt_environment".into(),
                    resource_id: Some(env.to_string()),
                    detail: json!({"project_id": project, "environment": name,
                                   "deployment_id": dep, "result": "failed",
                                   "reason": reason,
                                   "consecutive_failures": row.consecutive_failures + 1}),
                });
            }
        }
        _ => {
            sqlx::query(
                "UPDATE dbt.redeploy_schedules SET last_status = 'skipped', \
                    last_message = 'Skipped: the deployment ended before it ran.', \
                    failure_notified = false, updated_at = now() \
                  WHERE environment_id = $1",
            )
            .bind(env)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(mail)
}

/// Used by the API to decide whether an approval is needed now (kept beside the runner so the
/// API, the loop and the view share one definition).
pub fn approval_valid(row: &ScheduleRow, required: i32, release: Option<Uuid>) -> bool {
    row.approval_valid(required, release)
}
