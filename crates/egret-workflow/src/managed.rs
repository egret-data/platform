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
use egret_dbt_api::ports::{JobFlowPort, JobFlowSpec, PipelineFlowPort, PipelineFlowSpec};
use egret_metastore::Db;
use uuid::Uuid;

use crate::repo::{flow_cols, FlowRow};

/// The namespace of every hidden dbt flow.
pub const NAMESPACE: &str = "egret.dbt";
/// Whether `namespace` is egret's (`egret.dbt` or below): no person creates, renames or imports
/// a flow into it.
pub fn is_reserved_namespace(namespace: &str) -> bool {
    [NAMESPACE, SHEETS_NAMESPACE].iter().any(|ns| {
        namespace == *ns
            || namespace
                .strip_prefix(ns)
                .is_some_and(|rest| rest.starts_with('.'))
    })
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
        if !is_hidden
            && [
                crate::worker::handlers::dbt_engine_run::START_TYPE_ID,
                crate::worker::handlers::dbt_engine_run::STEP_TYPE_ID,
                crate::worker::handlers::dbt_engine_run::FINISH_TYPE_ID,
            ]
            .contains(&task.r#type.as_str())
        {
            return Err(format!(
                "task '{path}' has type {}, which only the flow egret creates for a dbt pipeline \
                 schedule may use: flow_system_managed",
                task.r#type
            ));
        }
        if task.r#type == crate::worker::handlers::dbt_run_pipeline::TYPE_ID && !is_hidden {
            return Err(format!(
                "task '{path}' has type {}, which only the flow egret creates for a dbt pipeline \
                 schedule may use: flow_system_managed",
                task.r#type
            ));
        }
        if task.r#type == crate::worker::handlers::sheets_refresh::TYPE_ID && !is_hidden {
            return Err(format!(
                "task '{path}' has type {}, which only the flow egret creates for a workbook \
                 refresh schedule may use: flow_system_managed",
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

/// Whether the stored triggers of the flow are as its owner asks: no manual switch, the copy of
/// `disabled` agrees with `enabled`, and an enabled schedule has a next date.
async fn trigger_in_step(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    flow: Uuid,
    triggers: &[String],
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
    let stored: Vec<(String, bool, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT trigger_id, disabled, next_evaluation_date FROM workflow.triggers \
          WHERE flow_id = $1",
    )
    .bind(flow)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    if stored.len() != triggers.len() {
        return Ok(false);
    }
    Ok(triggers.iter().all(|id| {
        stored.iter().any(|(t, disabled, next)| {
            t == id && *disabled == !enabled && (!enabled || next.is_some())
        })
    }))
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
        upsert(
            &self.db,
            &Hidden {
                workspace: spec.workspace,
                namespace: NAMESPACE,
                flow_id: &flow_id(spec.job),
                managed_by: MANAGED_BY,
                src: &source(spec),
                by: spec.by,
                triggers: &["schedule".to_string()],
                enabled: spec.enabled,
                what: &format!("dbt job {}", spec.job),
            },
        )
        .await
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

/// One hidden flow, as its owner wants it.
struct Hidden<'a> {
    workspace: Uuid,
    namespace: &'a str,
    flow_id: &'a str,
    managed_by: &'a str,
    src: &'a str,
    by: Option<Uuid>,
    /// The ids of the triggers `src` declares.
    triggers: &'a [String],
    enabled: bool,
    /// For messages: "dbt job <id>".
    what: &'a str,
}

/// Write the flow if it differs from what is stored, register its triggers and publish it live,
/// all in one transaction. Somebody's own flow that holds the name is never taken over.
async fn upsert(db: &Db, h: &Hidden<'_>) -> Result<()> {
    let parsed = crate::spec::parse(h.src)
        .map_err(|e| Error::InvalidInput(format!("the flow of {}: {}", h.what, e.message)))?;
    let plan = serde_json::to_value(&parsed)
        .map_err(|e| Error::Internal(anyhow::anyhow!("serializing the flow: {e}")))?;
    let mut tx = db.pool.begin().await.map_err(db_err)?;
    let found: Option<FlowRow> = sqlx::query_as(concat!(
        "SELECT ",
        flow_cols!(),
        " FROM workflow.flows WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3 \
          FOR UPDATE"
    ))
    .bind(h.workspace)
    .bind(h.namespace)
    .bind(h.flow_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    let row = match found {
        Some(row) if row.managed_by.as_deref() != Some(h.managed_by) => {
            return Err(Error::Conflict(format!(
                "flow {}/{} exists and is not managed by {}",
                h.namespace, h.flow_id, h.managed_by
            )));
        }
        Some(row)
            if row.source == h.src
                && row.deleted_at.is_none()
                && row.live_version_id.is_some()
                && trigger_in_step(&mut tx, row.id, h.triggers, h.enabled).await? =>
        {
            return Ok(());
        }
        Some(row) => {
            // Someone switched a trigger by hand (or a bug did): the switch is not part of the
            // source, so put it back before `scheduler::sync` derives the copy.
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
            .bind(h.src)
            .bind(&plan)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?
        }
        None => sqlx::query_as(concat!(
            "INSERT INTO workflow.flows \
               (workspace_id, namespace, flow_id, source, plan, created_by, managed_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING ",
            flow_cols!()
        ))
        .bind(h.workspace)
        .bind(h.namespace)
        .bind(h.flow_id)
        .bind(h.src)
        .bind(&plan)
        .bind(h.by)
        .bind(h.managed_by)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?,
    };
    crate::scheduler::sync(&mut tx, &row, false).await?;
    // Published live in the same transaction: a flow whose trigger exists but which has no
    // live version would be refused at fire time.
    let snapshot = serde_json::json!({ "source": h.src, "plan": parsed, "warnings": [] });
    let note = format!("managed by {}", h.managed_by);
    let version: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.flow_versions (flow_id, version, snapshot, note, created_by) \
         SELECT $1, COALESCE(MAX(version), 0) + 1, $2, $4, $3 \
           FROM workflow.flow_versions WHERE flow_id = $1 RETURNING id",
    )
    .bind(row.id)
    .bind(&snapshot)
    .bind(h.by)
    .bind(&note)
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

// ── Pipelines (P4.4 b2b): `managed_by = 'release'` ────────────────────────────────────────────

/// The namespace of the hidden flows of pipelines (inside egret's reserved one).
pub const PIPELINE_NAMESPACE: &str = "egret.dbt.pipeline";
/// What `workflow.flows.managed_by` holds for them.
pub const PIPELINE_MANAGED_BY: &str = "release";

/// The flow id of a pipeline in an environment.
pub fn pipeline_flow_id(environment: Uuid, pipeline: &str) -> String {
    format!("pipe-{environment}-{pipeline}")
}

/// The YAML of a pipeline's flow: one `Schedule` trigger per cron of the pinned file and one
/// `io.egret.dbt.RunPipeline` task.
pub fn pipeline_source(spec: &PipelineFlowSpec) -> String {
    if spec.engine_runtime && !spec.steps.is_empty() {
        return pipeline_source_engine(spec);
    }
    let q = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    let mut out = format!(
        "id: {id}\nnamespace: {ns}\ndescription: {desc}\ntasks:\n  - id: run\n    type: {task}\n    \
         environment: {env}\n    pipeline: {name}\ntriggers:\n",
        id = pipeline_flow_id(spec.environment, &spec.pipeline),
        ns = PIPELINE_NAMESPACE,
        desc = q("Schedule of a dbt pipeline. Managed by egret: change the pipeline file, not this flow."),
        task = crate::worker::handlers::dbt_run_pipeline::TYPE_ID,
        env = q(&spec.environment.to_string()),
        name = q(&spec.pipeline),
    );
    push_triggers(&mut out, spec);
    out
}

/// R1.5 PR 5a: `StartRun` -> a `Dag` of `RunStep` (one per step, chained in run order, as today's
/// runner does one at a time) -> `FinishRun` in `afterExecution`. The `Dag` is skipped when
/// `StartRun` records no run (paused, overlap), and `FinishRun` settles the run however the
/// execution ended.
// TODO(PR 4): `pool:` on RunStep.
// TODO(5b): relax the chain to the steps' own `after` lists; `concurrency:` from `on_overlap`.
fn pipeline_source_engine(spec: &PipelineFlowSpec) -> String {
    use crate::worker::handlers::dbt_engine_run::{FINISH_TYPE_ID, START_TYPE_ID, STEP_TYPE_ID};
    let q = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    let env = q(&spec.environment.to_string());
    let name = q(&spec.pipeline);
    let mut out = format!(
        "id: {id}\nnamespace: {ns}\ndescription: {desc}\ninputs:\n  - id: run_id\n    type: STRING\n    \
         required: false\n    defaults: \"\"\ntasks:\n  - id: start\n    type: {START_TYPE_ID}\n    environment: {env}\n    \
         pipeline: {name}\n    run: {run}\n  - id: steps\n    type: io.kestra.plugin.core.flow.Dag\n    \
         runIf: {skip}\n    tasks:\n",
        id = pipeline_flow_id(spec.environment, &spec.pipeline),
        ns = PIPELINE_NAMESPACE,
        desc = q("Schedule of a dbt pipeline. Managed by egret: change the pipeline file, not this flow."),
        run = q("{{ inputs.run_id ?? '' }}"),
        skip = q("{{ outputs.start.skipped == false }}"),
    );
    let mut prev: Option<&str> = None;
    for s in &spec.steps {
        out.push_str(&format!(
            "      - task:\n          id: {id}\n          type: {STEP_TYPE_ID}\n          \
             environment: {env}\n          pipeline: {name}\n          run: {run}\n          \
             step: {id}\n",
            id = q(&s.id),
            run = q("{{ outputs.start.run_id }}"),
        ));
        if let Some(t) = s.timeout_s {
            out.push_str(&format!("          timeout: PT{t}S\n"));
        }
        if let Some(r) = &s.retry {
            if let Some(max) = r.exponential_max_s {
                out.push_str(&format!(
                    "          retry:\n            type: exponential\n            \
                     interval: PT{}S\n            maxAttempts: {}\n            \
                     maxInterval: PT{max}S\n            delayFactor: 2.0\n",
                    r.delay_s, r.max_attempts
                ));
            } else {
                out.push_str(&format!(
                    "          retry:\n            type: constant\n            \
                     interval: PT{}S\n            maxAttempts: {}\n",
                    r.delay_s, r.max_attempts
                ));
            }
        }
        if s.continue_on_failure {
            out.push_str("          allowFailure: true\n");
        }
        if let Some(p) = prev {
            out.push_str(&format!("        dependsOn:\n          - {}\n", q(p)));
        }
        prev = Some(&s.id);
    }
    out.push_str(&format!(
        "afterExecution:\n  - id: finish\n    type: {FINISH_TYPE_ID}\n    run: {run}\n    state: {state}\n\
         triggers:\n",
        run = q("{{ outputs.start.run_id }}"),
        state = q("{{ execution.state }}"),
    ));
    push_triggers(&mut out, spec);
    out
}

fn push_triggers(out: &mut String, spec: &PipelineFlowSpec) {
    let q = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    for (i, (cron, tz)) in spec.schedules.iter().enumerate() {
        out.push_str(&format!(
            "  - id: {id}\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: {cron}\n    \
             timezone: {tz}\n    disabled: {disabled}\n    allowConcurrent: true\n    \
             recoverMissedSchedules: NONE\n",
            id = pipeline_trigger_id(i),
            cron = q(cron),
            tz = q(tz),
            disabled = !spec.enabled,
        ));
    }
}

fn pipeline_trigger_id(i: usize) -> String {
    format!("schedule-{i}")
}

#[derive(Clone)]
pub struct HiddenPipelineFlows {
    db: Db,
}

impl HiddenPipelineFlows {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl PipelineFlowPort for HiddenPipelineFlows {
    async fn sync(&self, spec: &PipelineFlowSpec) -> Result<()> {
        // An engine-driven pipeline keeps its flow without a schedule too: manual, backfill and
        // asset runs start executions of it (5b).
        let engine = spec.engine_runtime && !spec.steps.is_empty();
        if spec.schedules.is_empty() && !engine {
            return self
                .remove(spec.workspace, spec.environment, &spec.pipeline)
                .await;
        }
        let triggers: Vec<String> = (0..spec.schedules.len()).map(pipeline_trigger_id).collect();
        upsert(
            &self.db,
            &Hidden {
                workspace: spec.workspace,
                namespace: PIPELINE_NAMESPACE,
                flow_id: &pipeline_flow_id(spec.environment, &spec.pipeline),
                managed_by: PIPELINE_MANAGED_BY,
                src: &pipeline_source(spec),
                by: spec.by,
                triggers: &triggers,
                enabled: spec.enabled,
                what: &format!(
                    "pipeline {} in environment {}",
                    spec.pipeline, spec.environment
                ),
            },
        )
        .await
    }

    async fn remove(&self, workspace: Uuid, environment: Uuid, pipeline: &str) -> Result<()> {
        let mut tx = self.db.pool.begin().await.map_err(db_err)?;
        let gone: Option<FlowRow> = sqlx::query_as(concat!(
            "DELETE FROM workflow.flows \
             WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3 AND managed_by = 'release' \
             RETURNING ",
            flow_cols!()
        ))
        .bind(workspace)
        .bind(PIPELINE_NAMESPACE)
        .bind(pipeline_flow_id(environment, pipeline))
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if let Some(row) = gone {
            crate::scheduler::sync(&mut tx, &row, true).await?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn start(
        &self,
        workspace: Uuid,
        environment: Uuid,
        pipeline: &str,
        run: Uuid,
    ) -> Result<Uuid> {
        let (id, source): (Uuid, String) = sqlx::query_as(
            "SELECT id, source FROM workflow.flows \
              WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3 \
                AND managed_by = $4 AND deleted_at IS NULL AND live_version_id IS NOT NULL",
        )
        .bind(workspace)
        .bind(PIPELINE_NAMESPACE)
        .bind(pipeline_flow_id(environment, pipeline))
        .bind(PIPELINE_MANAGED_BY)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| Error::NotFound(format!("the flow of pipeline {pipeline}")))?;
        // Only the engine-compiled flow takes a run to bind.
        if !source.contains(crate::worker::handlers::dbt_engine_run::START_TYPE_ID) {
            return Err(Error::Conflict(
                "the pipeline's flow is not engine-driven yet".into(),
            ));
        }
        crate::worker::start_execution(
            &self.db.pool,
            workspace,
            Some(id),
            &source,
            serde_json::json!({ "run_id": run.to_string() }),
        )
        .await
    }

    async fn kill_execution(&self, workspace: Uuid, execution: Uuid) -> Result<()> {
        crate::worker::kill_execution(&self.db.pool, workspace, execution, true)
            .await
            .map(|_| ())
    }

    async fn existing(&self) -> Result<Vec<(Uuid, Uuid, String)>> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT workspace_id, flow_id FROM workflow.flows WHERE managed_by = 'release'",
        )
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        // `pipe-<36-char uuid>-<name>`
        Ok(rows
            .into_iter()
            .filter_map(|(ws, id)| {
                let rest = id.strip_prefix("pipe-")?;
                let env = Uuid::parse_str(rest.get(..36)?).ok()?;
                let name = rest.get(37..)?;
                Some((ws, env, name.to_string()))
            })
            .collect())
    }
}

/// R1.5 PR 7: the read-only view the dbt report of legacy workflows takes of the flows a person
/// wrote. It never selects an egret-managed flow (`managed_by` set) or a trashed one, and it
/// writes nothing.
#[derive(Clone)]
pub struct UserFlows {
    db: Db,
}

impl UserFlows {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl egret_dbt_api::ports::LegacyFlowPort for UserFlows {
    async fn list(
        &self,
        workspace: Uuid,
        limit: i64,
    ) -> Result<(Vec<egret_dbt_api::ports::LegacyFlowSource>, bool)> {
        let rows: Vec<(Uuid, String, String, Option<Uuid>, String)> = sqlx::query_as(
            "SELECT id, namespace, flow_id, folder_id, source FROM workflow.flows \
              WHERE workspace_id = $1 AND deleted_at IS NULL AND managed_by IS NULL \
              ORDER BY updated_at DESC, id LIMIT $2",
        )
        .bind(workspace)
        .bind(limit + 1)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        let truncated = rows.len() as i64 > limit;
        Ok((
            rows.into_iter()
                .take(limit.max(0) as usize)
                .map(|(id, namespace, flow_id, folder_id, source)| {
                    egret_dbt_api::ports::LegacyFlowSource {
                        id,
                        namespace,
                        flow_id,
                        folder_id,
                        source,
                    }
                })
                .collect(),
            truncated,
        ))
    }

    async fn get(
        &self,
        workspace: Uuid,
        id: Uuid,
    ) -> Result<egret_dbt_api::ports::LegacyFlowSource> {
        let row: Option<(Uuid, String, String, Option<Uuid>, String)> = sqlx::query_as(
            "SELECT id, namespace, flow_id, folder_id, source FROM workflow.flows \
              WHERE workspace_id = $1 AND id = $2 AND deleted_at IS NULL AND managed_by IS NULL",
        )
        .bind(workspace)
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(db_err)?;
        row.map(|(id, namespace, flow_id, folder_id, source)| {
            egret_dbt_api::ports::LegacyFlowSource {
                id,
                namespace,
                flow_id,
                folder_id,
                source,
            }
        })
        .ok_or_else(|| egret_core::Error::NotFound("flow not found".into()))
    }

    async fn connections(&self, workspace: Uuid) -> Result<Vec<(Uuid, String)>> {
        sqlx::query_as("SELECT id, name FROM query.databases WHERE workspace_id = $1")
            .bind(workspace)
            .fetch_all(&self.db.pool)
            .await
            .map_err(db_err)
    }
}

// ── Sheets (R5 S4 B4): `managed_by = 'sheets'` ────────────────────────────────────────────────

/// The namespace of every hidden refresh flow of a workbook.
pub const SHEETS_NAMESPACE: &str = "egret.sheets";
/// What `workflow.flows.managed_by` holds for them.
pub const SHEETS_MANAGED_BY: &str = "sheets";

/// The flow id of a workbook's refresh.
pub fn sheets_flow_id(workbook: Uuid) -> String {
    format!("refresh-{workbook}")
}

/// The YAML of a workbook's refresh flow (strings as JSON, so a zone cannot break out).
pub fn sheets_source(spec: &egret_analytics_api::RefreshFlowSpec) -> String {
    let q = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    format!(
        "id: {id}\nnamespace: {ns}\ndescription: {desc}\ntasks:\n  - id: refresh\n    type: {task}\n    workbook: {wb}\n\
         triggers:\n  - id: schedule\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: {cron}\n    \
         timezone: {tz}\n    disabled: {disabled}\n    allowConcurrent: true\n    recoverMissedSchedules: NONE\n",
        id = sheets_flow_id(spec.workbook),
        ns = SHEETS_NAMESPACE,
        desc = q("Refresh schedule of a workbook. Managed by egret: change the workbook, not this flow."),
        task = crate::worker::handlers::sheets_refresh::TYPE_ID,
        wb = q(&spec.workbook.to_string()),
        cron = q(&spec.cron),
        tz = q(&spec.timezone),
        disabled = !spec.enabled,
    )
}

/// The hidden flows of workbook refresh schedules (`egret.sheets` / `refresh-<workbook id>`).
#[derive(Clone)]
pub struct SheetFlows {
    db: Db,
}

impl SheetFlows {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl egret_analytics_api::SheetRefreshFlowPort for SheetFlows {
    async fn sync(
        &self,
        spec: egret_analytics_api::RefreshFlowSpec,
    ) -> std::result::Result<(), String> {
        upsert(
            &self.db,
            &Hidden {
                workspace: spec.workspace,
                namespace: SHEETS_NAMESPACE,
                flow_id: &sheets_flow_id(spec.workbook),
                managed_by: SHEETS_MANAGED_BY,
                src: &sheets_source(&spec),
                by: Some(spec.by),
                triggers: &["schedule".to_string()],
                enabled: spec.enabled,
                what: &format!("workbook {}", spec.workbook),
            },
        )
        .await
        .map_err(|e| e.to_string())
    }

    async fn remove(&self, workspace: Uuid, workbook: Uuid) -> std::result::Result<(), String> {
        let run = async {
            let mut tx = self.db.pool.begin().await.map_err(db_err)?;
            let gone: Option<FlowRow> = sqlx::query_as(concat!(
                "DELETE FROM workflow.flows \
                 WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3 \
                   AND managed_by = 'sheets' RETURNING ",
                flow_cols!()
            ))
            .bind(workspace)
            .bind(SHEETS_NAMESPACE)
            .bind(sheets_flow_id(workbook))
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            if let Some(row) = gone {
                crate::scheduler::sync(&mut tx, &row, true).await?;
            }
            tx.commit().await.map_err(db_err)?;
            Ok::<(), Error>(())
        };
        run.await.map_err(|e| e.to_string())
    }

    async fn next_run(
        &self,
        workspace: Uuid,
        workbook: Uuid,
    ) -> std::result::Result<Option<chrono::DateTime<chrono::Utc>>, String> {
        let next: Option<Option<chrono::DateTime<chrono::Utc>>> = sqlx::query_scalar(
            "SELECT t.next_evaluation_date FROM workflow.triggers t \
               JOIN workflow.flows f ON f.id = t.flow_id \
              WHERE f.workspace_id = $1 AND f.namespace = $2 AND f.flow_id = $3 \
                AND f.deleted_at IS NULL AND NOT t.disabled",
        )
        .bind(workspace)
        .bind(SHEETS_NAMESPACE)
        .bind(sheets_flow_id(workbook))
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(next.flatten())
    }
}
