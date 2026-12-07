//! The hidden flow of a dbt job schedule (P3 BE#3).
//!
//! A dbt job with a cron owns one flow, `egret.dbt` / `job-<job id>`, marked `managed_by =
//! 'dbt'`: a `Schedule` trigger and one `io.egret.dbt.RunJob` task. dbt keeps it in step with the
//! job through [`egret_dbt_api::ports::JobFlowPort`]; this is the only writer of such a flow.
//! Everything else is refused (`409 flow_system_managed`, see `routes`) and the flow is left out of
//! lists, search and export, as a system-managed secret is.
//!
//! The writes here go around the routes on purpose (they would answer 409), but not around the
//! rules: the source is parsed and checked as a publish does, the trigger rows are registered in
//! the same transaction (`scheduler::sync`), and the flow is published live.

use async_trait::async_trait;
use egret_core::{Error, Result};
use egret_dbt_api::ports::{JobFlowPort, JobFlowSpec};
use egret_metastore::Db;
use uuid::Uuid;

use crate::repo::{flow_cols, FlowRow};

/// The namespace of every hidden dbt flow.
pub const NAMESPACE: &str = "egret.dbt";
/// Whether `namespace` is egret's (`egret.dbt` or below): no person creates, renames or imports
/// a flow into it.
pub fn is_reserved_namespace(namespace: &str) -> bool {
    namespace == NAMESPACE
        || namespace
            .strip_prefix(NAMESPACE)
            .is_some_and(|rest| rest.starts_with('.'))
}
/// What `workflow.flows.managed_by` holds for them.
pub const MANAGED_BY: &str = "dbt";

/// Refuse what only egret's own flow of a dbt job may contain, in a flow a person writes.
///
/// * `io.egret.dbt.RunJob` starts a run of any job of the workspace as the job's run-as
///   principal and checks no permission of its own, so a flow that holds it must be one egret
///   made for the job (`is_hidden`). Anywhere else it would let `workflow:manage` stand in for
///   `dbt:job:run`.
/// * A `Subflow` aimed at `egret.dbt` (or below) names the same hidden flows through the back
///   door. A target that only a template spells out is refused when it runs
///   (`worker::subflow`), where it is rendered.
///
/// `Err` carries the message of a `400`, as any other refused task does.
pub fn refuse_managed_only_tasks(
    flow: &crate::models::Flow,
    is_hidden: bool,
) -> std::result::Result<(), String> {
    for (path, task) in crate::spec::path::every_task(flow) {
        if task.r#type == crate::worker::handlers::dbt_run_job::TYPE_ID && !is_hidden {
            return Err(format!(
                "task '{path}' has type {}, which only the flow egret creates for a dbt job schedule \
                 may use: flow_system_managed",
                task.r#type
            ));
        }
        if let crate::models::TaskKind::Subflow(s) = &task.kind {
            if s.namespace.as_deref().is_some_and(is_reserved_namespace) {
                return Err(format!(
                    "task '{path}' starts a flow in the namespace `{NAMESPACE}`, which is egret's \
                     own: flow_system_managed"
                ));
            }
        }
    }
    Ok(())
}

/// The flow id of a job.
pub fn flow_id(job: Uuid) -> String {
    format!("job-{job}")
}

/// The YAML of a job's flow. Strings go in as JSON, which is YAML, so a cron or zone name
/// cannot break out of its line.
pub fn source(spec: &JobFlowSpec) -> String {
    let q = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    format!(
        "id: {id}\nnamespace: {ns}\ndescription: {desc}\ntasks:\n  - id: run\n    type: {task}\n    job: {job}\n\
         triggers:\n  - id: schedule\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: {cron}\n    \
         timezone: {tz}\n    disabled: {disabled}\n    allowConcurrent: true\n    recoverMissedSchedules: NONE\n",
        id = flow_id(spec.job),
        ns = NAMESPACE,
        desc = q("Schedule of a dbt job. Managed by egret: change the job, not this flow."),
        task = crate::worker::handlers::dbt_run_job::TYPE_ID,
        job = q(&spec.job.to_string()),
        cron = q(&spec.cron),
        tz = q(&spec.timezone),
        disabled = !spec.enabled,
    )
}

/// Whether the stored trigger of the flow is as the job asks: no manual switch, the copy of
/// `disabled` agrees with `enabled`, and an enabled schedule has a next date.
async fn trigger_in_step(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    flow: Uuid,
    enabled: bool,
) -> Result<bool> {
    let switched: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workflow.disabled_triggers WHERE flow_id = $1)",
    )
    .bind(flow)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if switched {
        return Ok(false);
    }
    let t: Option<(bool, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT disabled, next_evaluation_date FROM workflow.triggers \
          WHERE flow_id = $1 AND trigger_id = 'schedule'",
    )
    .bind(flow)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(match t {
        None => false,
        Some((disabled, next)) => disabled == !enabled && (!enabled || next.is_some()),
    })
}

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(anyhow::anyhow!("{e}"))
}

#[derive(Clone)]
pub struct HiddenJobFlows {
    db: Db,
}

impl HiddenJobFlows {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl JobFlowPort for HiddenJobFlows {
    async fn sync(&self, spec: &JobFlowSpec) -> Result<()> {
        let src = source(spec);
        let parsed = crate::spec::parse(&src).map_err(|e| {
            Error::InvalidInput(format!("the flow of dbt job {}: {}", spec.job, e.message))
        })?;
        let plan = serde_json::to_value(&parsed)
            .map_err(|e| Error::Internal(anyhow::anyhow!("serializing the flow: {e}")))?;
        let fid = flow_id(spec.job);
        let mut tx = self.db.pool.begin().await.map_err(db_err)?;
        let found: Option<FlowRow> = sqlx::query_as(concat!(
            "SELECT ",
            flow_cols!(),
            " FROM workflow.flows WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3 \
              FOR UPDATE"
        ))
        .bind(spec.workspace)
        .bind(NAMESPACE)
        .bind(&fid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        let row = match found {
            Some(row) if row.managed_by.as_deref() != Some(MANAGED_BY) => {
                // Somebody's own flow holds the name: never take it over.
                return Err(Error::Conflict(format!(
                    "flow {NAMESPACE}/{fid} exists and is not managed by dbt"
                )));
            }
            Some(row)
                if row.source == src
                    && row.deleted_at.is_none()
                    && row.live_version_id.is_some()
                    && trigger_in_step(&mut tx, row.id, spec.enabled).await? =>
            {
                return Ok(());
            }
            Some(row) => {
                // Someone switched the trigger by hand (or a bug did): the switch is not part
                // of the source, so put it back before `scheduler::sync` derives the copy.
                sqlx::query("DELETE FROM workflow.disabled_triggers WHERE flow_id = $1")
                    .bind(row.id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                sqlx::query_as(concat!(
                "UPDATE workflow.flows SET source = $2, plan = $3, deleted_at = NULL, updated_at = now() \
                 WHERE id = $1 RETURNING ",
                flow_cols!()
            ))
            .bind(row.id)
            .bind(&src)
            .bind(&plan)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?
            }
            None => sqlx::query_as(concat!(
                "INSERT INTO workflow.flows \
                   (workspace_id, namespace, flow_id, source, plan, created_by, managed_by) \
                 VALUES ($1, $2, $3, $4, $5, $6, 'dbt') RETURNING ",
                flow_cols!()
            ))
            .bind(spec.workspace)
            .bind(NAMESPACE)
            .bind(&fid)
            .bind(&src)
            .bind(&plan)
            .bind(spec.by)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?,
        };
        crate::scheduler::sync(&mut tx, &row, false).await?;
        // Published live in the same transaction: a flow whose trigger exists but which has no
        // live version would be refused at fire time.
        let snapshot = serde_json::json!({ "source": src, "plan": parsed, "warnings": [] });
        let version: Uuid = sqlx::query_scalar(
            "INSERT INTO workflow.flow_versions (flow_id, version, snapshot, note, created_by) \
             SELECT $1, COALESCE(MAX(version), 0) + 1, $2, 'managed by dbt', $3 \
               FROM workflow.flow_versions WHERE flow_id = $1 RETURNING id",
        )
        .bind(row.id)
        .bind(&snapshot)
        .bind(spec.by)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query("UPDATE workflow.flows SET live_version_id = $2, state = 'live' WHERE id = $1")
            .bind(row.id)
            .bind(version)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn remove(&self, workspace: Uuid, job: Uuid) -> Result<()> {
        let mut tx = self.db.pool.begin().await.map_err(db_err)?;
        let gone: Option<FlowRow> = sqlx::query_as(concat!(
            "DELETE FROM workflow.flows \
             WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3 AND managed_by = 'dbt' \
             RETURNING ",
            flow_cols!()
        ))
        .bind(workspace)
        .bind(NAMESPACE)
        .bind(flow_id(job))
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if let Some(row) = gone {
            crate::scheduler::sync(&mut tx, &row, true).await?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn existing(&self) -> Result<Vec<(Uuid, Uuid)>> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT workspace_id, flow_id FROM workflow.flows WHERE managed_by = 'dbt'",
        )
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .filter_map(|(ws, id)| {
                id.strip_prefix("job-")
                    .and_then(|j| Uuid::parse_str(j).ok())
                    .map(|j| (ws, j))
            })
            .collect())
    }
}
