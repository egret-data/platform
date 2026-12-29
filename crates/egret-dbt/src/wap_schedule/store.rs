//! Rows, views and the API's schedule operations (create, edit, approve, take over).

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::codes;
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::{json, Value};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::env_access::internal;
use crate::error::{DbtHttpError, DbtResult};
use crate::release_store::{self, AuditNote};
use crate::wap_schedule::{next_after, Form};

pub(crate) const ROW_COLS: &str = "environment_id, enabled, cadence, hour, minute, \
    weekday, timezone, cron, next_run_at, owner_id, paused_reason, approvals, \
    approved_release_id, approved_form, approved_required, approved_at, approval_lapsed, \
    last_deployment_id, last_run_at, last_status, last_message, consecutive_failures, \
    failure_notified, claim_token, lease_until";

#[derive(Debug, Clone, FromRow)]
pub struct ScheduleRow {
    pub environment_id: Uuid,
    pub enabled: bool,
    pub cadence: String,
    pub hour: Option<i16>,
    pub minute: i16,
    pub weekday: Option<i16>,
    pub timezone: String,
    pub cron: String,
    pub next_run_at: Option<DateTime<Utc>>,
    pub owner_id: Option<Uuid>,
    pub paused_reason: Option<String>,
    pub approvals: Value,
    pub approved_release_id: Option<Uuid>,
    pub approved_form: Option<Value>,
    pub approved_required: Option<i16>,
    pub approved_at: Option<DateTime<Utc>>,
    pub approval_lapsed: bool,
    pub last_deployment_id: Option<Uuid>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    pub last_message: Option<String>,
    pub consecutive_failures: i32,
    pub failure_notified: bool,
    pub claim_token: Option<Uuid>,
    pub lease_until: Option<DateTime<Utc>>,
}

impl ScheduleRow {
    pub fn form(&self) -> Result<Form, String> {
        Form::from_columns(
            &self.cadence,
            self.hour,
            self.minute,
            self.weekday,
            self.timezone.clone(),
        )
    }

    /// Distinct approvers recorded for the current form and release.
    pub fn approvals_count(&self) -> i32 {
        approvals_count(&self.approvals)
    }

    /// Whether the recorded approval covers this release, form and policy.
    pub fn approval_valid(&self, required: i32, release_id: Option<Uuid>) -> bool {
        if required <= 0 {
            return true;
        }
        let Some(form) = self.form().ok() else {
            return false;
        };
        release_id.is_some()
            && self.approved_release_id == release_id
            && self.approved_form.as_ref() == Some(&form.to_json())
            && self
                .approved_required
                .map(|r| i32::from(r) >= required)
                .unwrap_or(false)
            && self.approvals_count() >= required
    }
}

pub fn approvals_count(v: &Value) -> i32 {
    let mut ids = std::collections::BTreeSet::new();
    for a in v.as_array().into_iter().flatten() {
        if let Some(id) = a.get("user_id").and_then(Value::as_str) {
            ids.insert(id.to_string());
        } else if let Some(id) = a.get("user_id").and_then(Value::as_i64) {
            ids.insert(id.to_string());
        }
    }
    ids.len() as i32
}

/// Environment facts a schedule reads.
#[derive(Debug, Clone, FromRow)]
pub struct EnvFacts {
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub release_id: Option<Uuid>,
    pub promotion_policy: Value,
    pub wap: Value,
}

pub async fn env_facts(db: &Db, ws: Uuid, project: Uuid, env: Uuid) -> DbtResult<EnvFacts> {
    sqlx::query_as(
        "SELECT p.workspace_id, e.project_id, e.name, e.release_id, e.promotion_policy, e.wap \
           FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
          WHERE e.id = $1 AND e.project_id = $2 AND p.workspace_id = $3",
    )
    .bind(env)
    .bind(project)
    .bind(ws)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?
    .ok_or_else(|| ApiError::from(Error::NotFound("dbt environment".into())))
}

pub async fn load_row(pool: &sqlx::PgPool, env: Uuid) -> DbtResult<Option<ScheduleRow>> {
    let q = format!("SELECT {ROW_COLS} FROM dbt.redeploy_schedules WHERE environment_id = $1");
    sqlx::query_as(sqlx::AssertSqlSafe(q))
        .bind(env)
        .fetch_optional(pool)
        .await
        .map_err(internal)
}

pub async fn load_row_for_update(
    tx: &mut Transaction<'_, Postgres>,
    env: Uuid,
) -> DbtResult<Option<ScheduleRow>> {
    let q = format!(
        "SELECT {ROW_COLS} FROM dbt.redeploy_schedules WHERE environment_id = $1 FOR UPDATE"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(q))
        .bind(env)
        .fetch_optional(&mut **tx)
        .await
        .map_err(internal)
}

/// The schedule with `state` and approval fields computed from the current environment.
pub async fn view(
    db: &Db,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
) -> DbtResult<DbtRedeployScheduleView> {
    let facts = env_facts(db, ws, project, env).await?;
    let policy = release_store::parse_policy(facts.promotion_policy);
    let row = load_row(&db.pool, env).await?;
    let last_build_seconds: Option<i64> = sqlx::query_scalar(
        "SELECT GREATEST(EXTRACT(EPOCH FROM (finished_at - started_at))::bigint, 0) \
           FROM dbt.deployments \
          WHERE environment_id = $1 AND started_at IS NOT NULL AND finished_at IS NOT NULL \
          ORDER BY finished_at DESC LIMIT 1",
    )
    .bind(env)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?
    .flatten();
    let Some(row) = row else {
        return Ok(DbtRedeployScheduleView {
            schedule: None,
            last_build_seconds,
        });
    };
    let owner_name: Option<String> = match row.owner_id {
        Some(owner) => sqlx::query_scalar(
            "SELECT COALESCE(NULLIF(name, ''), email::text) FROM users WHERE id = $1",
        )
        .bind(owner)
        .fetch_optional(&db.pool)
        .await
        .map_err(internal)?,
        None => None,
    };
    let deployment_status: Option<String> = match row.last_deployment_id {
        Some(id) => sqlx::query_scalar("SELECT status FROM dbt.deployments WHERE id = $1")
            .bind(id)
            .fetch_optional(&db.pool)
            .await
            .map_err(internal)?,
        None => None,
    };
    let form = row
        .form()
        .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?;
    let required = policy.required_approvals;
    let valid = row.approval_valid(required, facts.release_id);
    let running = row.last_status.as_deref() == Some("running")
        && deployment_status
            .as_deref()
            .is_none_or(|s| matches!(s, "pending_approval" | "approved" | "deploying"));
    let failed = row.last_status.as_deref() == Some("failed")
        || (row.last_status.as_deref() == Some("running")
            && deployment_status.as_deref() == Some("failed"));
    let state = if row.paused_reason.is_some() {
        DbtRedeployScheduleState::Paused
    } else if !row.enabled {
        DbtRedeployScheduleState::Off
    } else if running {
        DbtRedeployScheduleState::Running
    } else if required > 0 && !valid {
        DbtRedeployScheduleState::WaitingApproval
    } else if failed {
        DbtRedeployScheduleState::Failed
    } else {
        DbtRedeployScheduleState::Scheduled
    };
    let dto = DbtRedeployScheduleDto {
        environment_id: env,
        enabled: row.enabled,
        cadence: form.cadence,
        hour: form.hour,
        minute: form.minute,
        weekday: form.weekday,
        timezone: form.timezone,
        next_run_at: row.next_run_at,
        state,
        last_run_at: row.last_run_at,
        last_status: row.last_status.clone(),
        last_message: row.last_message.clone(),
        last_deployment_id: row.last_deployment_id,
        consecutive_failures: row.consecutive_failures,
        owner: row.owner_id,
        owner_name,
        paused_reason: row.paused_reason.clone(),
        needs_approval: required > 0,
        required_approvals: required,
        approvals: row.approvals_count(),
        approved_release_id: row.approved_release_id,
        approval_lapsed: row.approval_lapsed,
    };
    Ok(DbtRedeployScheduleView {
        schedule: Some(dto),
        last_build_seconds,
    })
}

fn schedule_error(
    status: axum::http::StatusCode,
    code: &'static str,
    msg: &str,
) -> ApiError<DbtHttpError> {
    ApiError::Domain(DbtHttpError::Design {
        status,
        code,
        message: msg.to_string(),
        details: None,
    })
}

fn note(action: &'static str, env: Uuid, detail: Value) -> AuditNote {
    AuditNote {
        action,
        resource_type: "dbt_environment",
        id: env,
        detail,
    }
}

/// Create or change an environment's schedule. Only the owner may change it; editing the form
/// lapses the approval; the next run is the next firing (or none while waiting for approval).
pub async fn put_schedule(
    db: &Db,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
    user: Uuid,
    req: &DbtRedeployScheduleRequest,
) -> DbtResult<(DbtRedeployScheduleView, Vec<AuditNote>)> {
    let form = Form {
        cadence: req.cadence,
        hour: req.hour,
        minute: req.minute,
        weekday: req.weekday,
        timezone: req.timezone.clone(),
    };
    let cron = form
        .cron()
        .map_err(|e| ApiError::from(Error::InvalidInput(e)))?;
    let mut tx = db.pool.begin().await.map_err(internal)?;
    release_store::lock_project(&mut tx, ws, project).await?;
    let cur = release_store::env_lite(&mut tx, project, env).await?;
    let wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
        .bind(env)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    if !crate::wap::wap_state(&wap).enabled {
        return Err(ApiError::Domain(DbtHttpError::WapNotEnabled));
    }
    let release = cur
        .release_id
        .ok_or_else(|| ApiError::Domain(DbtHttpError::WapNoCurrentRelease))?;
    let required = cur.policy.required_approvals;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    let mut notes = Vec::new();
    let existing = load_row_for_update(&mut tx, env).await?;
    match existing {
        None => {
            let needs_approval = required > 0;
            let next = (req.enabled && !needs_approval)
                .then(|| next_after(&cron, &form.timezone, now))
                .transpose()
                .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?;
            sqlx::query(
                "INSERT INTO dbt.redeploy_schedules \
                  (environment_id, enabled, cadence, hour, minute, weekday, timezone, cron, \
                   next_run_at, owner_id) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(env)
            .bind(req.enabled)
            .bind(form.cadence_str())
            .bind(form.hour.map(|h| h as i16))
            .bind(form.minute as i16)
            .bind(form.weekday.map(|d| d as i16))
            .bind(&form.timezone)
            .bind(&cron)
            .bind(next)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            notes.push(note(
                "dbt_redeploy_schedule:create",
                env,
                json!({"project_id": project, "environment": cur.name, "form": form.to_json(),
                       "cron": cron, "enabled": req.enabled, "next_run_at": next,
                       "owner": user, "needs_approval": needs_approval}),
            ));
        }
        Some(row) => {
            if row.owner_id != Some(user) {
                return Err(schedule_error(
                    axum::http::StatusCode::FORBIDDEN,
                    codes::SCHEDULE_NOT_OWNER,
                    "Only the person who set this schedule can change it; take it over first.",
                ));
            }
            let old_form = row
                .form()
                .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?;
            let form_changed = old_form != form;
            let mut approvals = row.approvals.clone();
            let mut approved_release_id = row.approved_release_id;
            let mut approved_form = row.approved_form.clone();
            let mut approved_required = row.approved_required;
            let mut approved_at = row.approved_at;
            let mut lapsed = row.approval_lapsed;
            if form_changed {
                let had_approval = approved_release_id.is_some() || approvals_count(&approvals) > 0;
                approvals = json!([]);
                approved_release_id = None;
                approved_form = None;
                approved_required = None;
                approved_at = None;
                if had_approval {
                    lapsed = true;
                    notes.push(note(
                        "dbt_redeploy_schedule:lapse",
                        env,
                        json!({"project_id": project, "environment": cur.name,
                               "reason": "schedule_edited", "from": old_form.to_json(),
                               "to": form.to_json(), "release_id": release}),
                    ));
                }
            }
            let mut updated = row.clone();
            updated.cadence = form.cadence_str().to_string();
            updated.hour = form.hour.map(|h| h as i16);
            updated.minute = form.minute as i16;
            updated.weekday = form.weekday.map(|d| d as i16);
            updated.timezone = form.timezone.clone();
            updated.cron = cron.clone();
            updated.approvals = approvals.clone();
            updated.approved_release_id = approved_release_id;
            updated.approved_form = approved_form.clone();
            updated.approved_required = approved_required;
            updated.approval_lapsed = lapsed;
            let valid = updated.approval_valid(required, Some(release));
            let paused = row.paused_reason.is_some();
            let next = if req.enabled && !paused && (required == 0 || valid) {
                Some(
                    next_after(&cron, &form.timezone, now)
                        .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?,
                )
            } else {
                None
            };
            sqlx::query(
                "UPDATE dbt.redeploy_schedules SET enabled = $2, cadence = $3, hour = $4, \
                    minute = $5, weekday = $6, timezone = $7, cron = $8, next_run_at = $9, \
                    approvals = $10, approved_release_id = $11, approved_form = $12, \
                    approved_required = $13, approved_at = $14, approval_lapsed = $15, \
                    updated_at = now() \
                  WHERE environment_id = $1",
            )
            .bind(env)
            .bind(req.enabled)
            .bind(&updated.cadence)
            .bind(updated.hour)
            .bind(updated.minute)
            .bind(updated.weekday)
            .bind(&updated.timezone)
            .bind(&cron)
            .bind(next)
            .bind(&approvals)
            .bind(approved_release_id)
            .bind(&approved_form)
            .bind(approved_required)
            .bind(approved_at)
            .bind(lapsed)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            notes.push(note(
                "dbt_redeploy_schedule:change",
                env,
                json!({"project_id": project, "environment": cur.name,
                       "from": old_form.to_json(), "to": form.to_json(), "cron": cron,
                       "enabled": req.enabled, "form_changed": form_changed,
                       "next_run_at": next, "lapsed": lapsed}),
            ));
        }
    }
    tx.commit().await.map_err(internal)?;
    let v = view(db, ws, project, env).await?;
    Ok((v, notes))
}

/// Approve the schedule for its current release and form. A person who may approve deployments
/// does it once; nobody approves their own schedule where the policy forbids it for deployments.
pub async fn approve_schedule(
    db: &Db,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
    user: Uuid,
) -> DbtResult<(DbtRedeployScheduleView, Vec<AuditNote>)> {
    let mut tx = db.pool.begin().await.map_err(internal)?;
    release_store::lock_project(&mut tx, ws, project).await?;
    let cur = release_store::env_lite(&mut tx, project, env).await?;
    let row = load_row_for_update(&mut tx, env)
        .await?
        .ok_or_else(|| ApiError::from(Error::NotFound("dbt redeploy schedule".into())))?;
    let required = cur.policy.required_approvals;
    let form = row
        .form()
        .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?;
    if required <= 0 || row.approval_valid(required, cur.release_id) {
        return Err(schedule_error(
            axum::http::StatusCode::CONFLICT,
            codes::SCHEDULE_NOT_WAITING_APPROVAL,
            "The schedule is not waiting for approval.",
        ));
    }
    let release = cur
        .release_id
        .ok_or_else(|| ApiError::Domain(DbtHttpError::WapNoCurrentRelease))?;
    let email: Option<String> =
        sqlx::query_scalar("SELECT lower(email::text) FROM users WHERE id = $1")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
    let commit_author: Option<String> =
        sqlx::query_scalar("SELECT lower(commit_author) FROM dbt.releases WHERE id = $1")
            .bind(release)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?
            .flatten();
    if let Some(e) = release_store::self_approval(
        &cur.policy,
        row.owner_id,
        commit_author.as_deref(),
        user,
        email.as_deref(),
    ) {
        return Err(ApiError::Domain(e));
    }
    let mut approvals = row.approvals.as_array().cloned().unwrap_or_default();
    if approvals
        .iter()
        .any(|a| a.get("user_id").and_then(Value::as_str) == Some(user.to_string().as_str()))
    {
        return Err(schedule_error(
            axum::http::StatusCode::CONFLICT,
            codes::SCHEDULE_NOT_WAITING_APPROVAL,
            "You already approved this schedule.",
        ));
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    approvals.push(json!({"user_id": user, "at": now}));
    let approvals_v = Value::Array(approvals);
    let count = approvals_count(&approvals_v);
    let complete = count >= required;
    let mut approved_release_id = row.approved_release_id;
    let mut approved_form = row.approved_form.clone();
    let mut approved_required = row.approved_required;
    let mut approved_at = row.approved_at;
    let mut lapsed = row.approval_lapsed;
    if complete {
        approved_release_id = Some(release);
        approved_form = Some(form.to_json());
        approved_required = Some(required as i16);
        approved_at = Some(now);
        lapsed = false;
    }
    let next = if complete && row.enabled && row.paused_reason.is_none() {
        Some(
            next_after(&row.cron, &row.timezone, now)
                .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?,
        )
    } else {
        None
    };
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET approvals = $2, approved_release_id = $3, \
            approved_form = $4, approved_required = $5, approved_at = $6, \
            approval_lapsed = $7, next_run_at = $8, updated_at = now() \
          WHERE environment_id = $1",
    )
    .bind(env)
    .bind(&approvals_v)
    .bind(approved_release_id)
    .bind(&approved_form)
    .bind(approved_required)
    .bind(approved_at)
    .bind(lapsed)
    .bind(next)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    let notes = vec![note(
        "dbt_redeploy_schedule:approve",
        env,
        json!({"project_id": project, "environment": cur.name, "approver": user,
               "approvals": count, "required": required, "release_id": release,
               "complete": complete, "next_run_at": next}),
    )];
    Ok((view(db, ws, project, env).await?, notes))
}

/// Become the schedule's owner. Somebody who may deploy to the environment can take it over;
/// the pause an owner's lost access caused is cleared and the next run is recomputed.
pub async fn take_over(
    db: &Db,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
    user: Uuid,
) -> DbtResult<(DbtRedeployScheduleView, Vec<AuditNote>)> {
    let mut tx = db.pool.begin().await.map_err(internal)?;
    release_store::lock_project(&mut tx, ws, project).await?;
    let cur = release_store::env_lite(&mut tx, project, env).await?;
    let row = load_row_for_update(&mut tx, env)
        .await?
        .ok_or_else(|| ApiError::from(Error::NotFound("dbt redeploy schedule".into())))?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    let required = cur.policy.required_approvals;
    let valid = row.approval_valid(required, cur.release_id);
    let next = if row.enabled && (required == 0 || valid) {
        Some(
            next_after(&row.cron, &row.timezone, now)
                .map_err(|e| ApiError::from(Error::Internal(anyhow::anyhow!(e))))?,
        )
    } else {
        None
    };
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET owner_id = $2, paused_reason = NULL, \
            next_run_at = $3, updated_at = now() WHERE environment_id = $1",
    )
    .bind(env)
    .bind(user)
    .bind(next)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    let notes = vec![note(
        "dbt_redeploy_schedule:take_over",
        env,
        json!({"project_id": project, "environment": cur.name, "from": row.owner_id,
               "to": user, "was_paused": row.paused_reason, "next_run_at": next}),
    )];
    Ok((view(db, ws, project, env).await?, notes))
}

/// A schedule paused because its owner can no longer deploy here.
pub async fn pause_row(
    tx: &mut Transaction<'_, Postgres>,
    env: Uuid,
    reason: &str,
) -> DbtResult<()> {
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET paused_reason = $2, next_run_at = NULL, \
            claim_token = NULL, lease_until = NULL, updated_at = now() \
          WHERE environment_id = $1",
    )
    .bind(env)
    .bind(reason)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

pub(crate) fn pause_note(
    env: Uuid,
    project: Uuid,
    name: &str,
    owner: Option<Uuid>,
    reason: &str,
) -> AuditNote {
    note(
        "dbt_redeploy_schedule:pause",
        env,
        json!({"project_id": project, "environment": name, "owner": owner, "reason": reason}),
    )
}

/// Clears approvals whose release no longer matches the environment's current release.
pub(crate) async fn lapse_on_release_change(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    env: Uuid,
    new_release: Uuid,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT environment_id, approved_release_id FROM dbt.redeploy_schedules \
          WHERE environment_id = $1 AND approved_release_id IS NOT NULL \
            AND approved_release_id <> $2 FOR UPDATE",
    )
    .bind(env)
    .bind(new_release)
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    for (id, old) in rows {
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET approvals = '[]'::jsonb, \
                approved_release_id = NULL, approved_form = NULL, approved_required = NULL, \
                approved_at = NULL, approval_lapsed = true, next_run_at = NULL, \
                updated_at = now() WHERE environment_id = $1",
        )
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
        notes.push(note(
            "dbt_redeploy_schedule:lapse",
            id,
            json!({"project_id": project, "reason": "release_changed",
                   "from_release_id": old, "to_release_id": new_release}),
        ));
    }
    Ok(())
}

/// Clears approvals when the promotion policy's required approval count rises above what was
/// approved.
pub(crate) async fn lapse_on_policy(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    env: Uuid,
    new_required: i32,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    let rows: Vec<(Uuid, Option<i16>)> = sqlx::query_as(
        "SELECT environment_id, approved_required FROM dbt.redeploy_schedules \
          WHERE environment_id = $1 AND approved_release_id IS NOT NULL \
            AND approved_required IS NOT NULL AND approved_required < $2 FOR UPDATE",
    )
    .bind(env)
    .bind(new_required as i16)
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    for (id, old) in rows {
        sqlx::query(
            "UPDATE dbt.redeploy_schedules SET approvals = '[]'::jsonb, \
                approved_release_id = NULL, approved_form = NULL, approved_required = NULL, \
                approved_at = NULL, approval_lapsed = true, next_run_at = NULL, \
                updated_at = now() WHERE environment_id = $1",
        )
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
        notes.push(note(
            "dbt_redeploy_schedule:lapse",
            id,
            json!({"project_id": project, "reason": "policy_stricter",
                   "from_required": old, "to_required": new_required}),
        ));
    }
    Ok(())
}

/// Marks an approval lapsed when a run finds it no longer valid (release or policy changed).
pub(crate) async fn lapse_on_run(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    env: Uuid,
    row: &ScheduleRow,
    reason: &str,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    if row.approved_release_id.is_none() && row.approvals_count() == 0 && !row.approval_lapsed {
        return Ok(());
    }
    sqlx::query(
        "UPDATE dbt.redeploy_schedules SET approvals = '[]'::jsonb, \
            approved_release_id = NULL, approved_form = NULL, approved_required = NULL, \
            approved_at = NULL, approval_lapsed = true, next_run_at = NULL, \
            updated_at = now() WHERE environment_id = $1",
    )
    .bind(env)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    notes.push(note(
        "dbt_redeploy_schedule:lapse",
        env,
        json!({"project_id": project, "reason": reason,
               "from_release_id": row.approved_release_id}),
    ));
    Ok(())
}
