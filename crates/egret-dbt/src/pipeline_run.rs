//! Run now (P4.4): what a request may start, and the run row it becomes.
//!
//! A pipeline run is a `dbt.job_runs` row without a job; its steps are the file's steps in run
//! order, each already turned into the dbt command the runner executes. The copy that runs is the
//! one stamped into the release the environment pins, never the branch.

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::{
    DbtDeploymentType, DbtPipelineOverlap, DbtPipelineSpec, DbtRunPipelineRequest, DbtStepType,
};
use egret_metastore::Db;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::{deploy_validate, pipeline_spec};

/// `vars` of one run, serialised.
pub const MAX_VARS_BYTES: usize = 16 * 1024;

fn refuse<T>(e: DbtHttpError) -> DbtResult<T> {
    Err(ApiError::Domain(e))
}

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(Error::Internal(e.into()))
}

/// One step of the run, in run order.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedStep {
    pub step_id: String,
    pub step_type: String,
    pub label: Option<String>,
    /// What the runner executes, e.g. `build --select tag:daily`.
    pub command: String,
}

/// What a request becomes once it is checked against the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub partition: Option<String>,
    pub full_refresh: bool,
    pub vars: Option<Value>,
    pub steps: Vec<PlannedStep>,
}

fn parse_day(s: &str) -> Option<NaiveDate> {
    let d = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    (d.format("%Y-%m-%d").to_string() == s).then_some(d)
}

fn command_of(t: DbtStepType) -> Option<&'static str> {
    Some(match t {
        DbtStepType::DbtBuild => "build",
        DbtStepType::DbtRun => "run",
        DbtStepType::DbtTest => "test",
        DbtStepType::DbtSeed => "seed",
        DbtStepType::DbtSnapshot => "snapshot",
        DbtStepType::DbtSourceFreshness => "source freshness",
        DbtStepType::WaitAsset | DbtStepType::Notify => return None,
    })
}

fn type_name(t: DbtStepType) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

/// Checks a Run now request against the pipeline of the pinned release.
///
/// Refusals, in this order: the partition (`partition_required`, `partition_not_supported`,
/// `partition_invalid`), a full refresh on production without `confirm` equal to the name
/// (`confirmation_required`), `vars` (`invalid_vars`), then the file's steps. A step type the
/// runner does not run yet (`wait_asset`, `notify`) is `kind_not_supported`.
pub fn plan(
    spec: &DbtPipelineSpec,
    req: &DbtRunPipelineRequest,
    env: DbtDeploymentType,
    now: DateTime<Utc>,
) -> DbtResult<Plan> {
    let partition = match (&spec.partition, req.partition.as_deref()) {
        (Some(_), None) => return refuse(DbtHttpError::PartitionRequired),
        (None, Some(_)) => return refuse(DbtHttpError::PartitionNotSupported),
        (None, None) => None,
        (Some(p), Some(key)) => {
            let day = parse_day(key);
            let tz: Option<chrono_tz::Tz> = p.timezone.parse().ok();
            match (day, tz) {
                (Some(d), Some(tz)) if d >= p.start && d <= now.with_timezone(&tz).date_naive() => {
                    Some(key.to_string())
                }
                _ => return refuse(DbtHttpError::PartitionInvalid),
            }
        }
    };
    let full_refresh = req.full_refresh.unwrap_or(false);
    if full_refresh
        && env == DbtDeploymentType::Production
        && req.confirm.as_deref() != Some(spec.name.as_str())
    {
        return refuse(DbtHttpError::ConfirmationRequired);
    }
    let vars = match &req.vars {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => {
            let declared = |k: &String| spec.inputs.iter().any(|i| &i.name == k);
            if !m.keys().all(declared)
                || serde_json::to_vec(m).map_or(true, |b| b.len() > MAX_VARS_BYTES)
            {
                return refuse(DbtHttpError::InvalidVars);
            }
            Some(Value::Object(m.clone()))
        }
        Some(_) => return refuse(DbtHttpError::InvalidVars),
    };
    let order: Vec<String> = pipeline_spec::check(spec, None)
        .graph
        .nodes
        .into_iter()
        .map(|n| n.id)
        .collect();
    let mut steps = Vec::new();
    for id in order {
        let Some(step) = spec.steps.iter().find(|s| s.id == id) else {
            continue;
        };
        let Some(cmd) = command_of(step.step_type) else {
            return refuse(DbtHttpError::KindNotSupported);
        };
        let mut raw = cmd.to_string();
        for (flag, key) in [("--select", "select"), ("--exclude", "exclude")] {
            if let Some(v) = step.params.get(key).and_then(Value::as_str) {
                raw = format!("{raw} {flag} {v}");
            }
        }
        // A refresh rebuilds from scratch: only the commands that take the flag get it.
        if full_refresh
            && matches!(
                step.step_type,
                DbtStepType::DbtBuild
                    | DbtStepType::DbtRun
                    | DbtStepType::DbtSeed
                    | DbtStepType::DbtSnapshot
            )
        {
            raw.push_str(" --full-refresh");
        }
        let command = match deploy_validate::step(&raw) {
            Ok(c) => c,
            Err(_) => return refuse(DbtHttpError::PipelineInvalid),
        };
        steps.push(PlannedStep {
            step_id: step.id.clone(),
            step_type: type_name(step.step_type),
            label: step.label.clone(),
            command,
        });
    }
    Ok(Plan {
        partition,
        full_refresh,
        vars,
        steps,
    })
}

/// Why a run was not created.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// `on_overlap: skip` and the pipeline already has an active run in the environment (a
    /// partitioned run is held to its own key instead).
    Overlap,
    /// The partition already has an active run.
    PartitionRunning,
}

#[derive(Clone)]
pub struct PipelineRunRepo {
    db: Db,
}

impl PipelineRunRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Whether any release of the project has a file of this name (told apart from "the
    /// environment's release has none": 404 or 409).
    pub async fn known(&self, project: Uuid, name: &str) -> DbtResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.release_pipelines WHERE project_id = $1 AND name = $2)",
        )
        .bind(project)
        .bind(name)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Creates the queued run and its steps. One transaction under a lock per environment and
    /// pipeline, so two requests that race are told apart, not both let through.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        project: Uuid,
        env: Uuid,
        name: &str,
        on_overlap: DbtPipelineOverlap,
        plan: &Plan,
        user: Uuid,
    ) -> DbtResult<Result<Uuid, Refused>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("dbt-pipeline-run:{env}:{name}"))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let active = |partition: Option<&str>| {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM dbt.job_runs WHERE environment_id = $1 \
                 AND pipeline_name = $2 AND status IN ('queued','running') \
                 AND ($3::text IS NULL OR partition_key = $3))",
            )
            .bind(env)
            .bind(name)
            .bind(partition.map(String::from))
        };
        if plan.partition.is_some()
            && active(plan.partition.as_deref())
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?
        {
            return Ok(Err(Refused::PartitionRunning));
        }
        if on_overlap == DbtPipelineOverlap::Skip
            && plan.partition.is_none()
            && active(None).fetch_one(&mut *tx).await.map_err(internal)?
        {
            return Ok(Err(Refused::Overlap));
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, partition_key, \
             triggered_kind, triggered_user, release_id, git_sha, vars, full_refresh) \
             SELECT $1, $2, $3, $4, 'user', $5, e.release_id, \
               (SELECT r.sha FROM dbt.releases r WHERE r.id = e.release_id), $6, $7 \
             FROM dbt.environments e WHERE e.id = $2 AND e.project_id = $1 RETURNING id",
        )
        .bind(project)
        .bind(env)
        .bind(name)
        .bind(&plan.partition)
        .bind(user)
        .bind(&plan.vars)
        .bind(plan.full_refresh)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        for (i, s) in plan.steps.iter().enumerate() {
            sqlx::query(
                "INSERT INTO dbt.job_run_steps (run_id, idx, command, step_id, step_type, label) \
                 VALUES ($1,$2,$3,$4,$5,$6)",
            )
            .bind(id)
            .bind(i as i32)
            .bind(&s.command)
            .bind(&s.step_id)
            .bind(&s.step_type)
            .bind(&s.label)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(Ok(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn spec(yaml: &str) -> DbtPipelineSpec {
        pipeline_spec::parse_yaml(yaml).ok().unwrap().spec
    }

    const PLAIN: &str = "name: daily\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:x\n  - id: b\n    type: dbt.test\n    after: [a]\n";
    const PARTITIONED: &str = "name: p\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 10, 12, 0, 0).unwrap()
    }

    fn req(f: impl FnOnce(&mut DbtRunPipelineRequest)) -> DbtRunPipelineRequest {
        let mut r = DbtRunPipelineRequest::default();
        f(&mut r);
        r
    }

    fn code(r: DbtResult<Plan>) -> String {
        match r {
            Err(ApiError::Domain(e)) => format!("{e:?}"),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn steps_become_commands_in_run_order() {
        let p = plan(
            &spec(PLAIN),
            &req(|_| {}),
            DbtDeploymentType::Staging,
            now(),
        )
        .ok()
        .unwrap();
        let cmds: Vec<&str> = p.steps.iter().map(|s| s.command.as_str()).collect();
        assert_eq!(cmds, ["build --select tag:x", "test"]);
        assert_eq!(p.steps[0].step_type, "dbt.build");
        assert_eq!(p.partition, None);
    }

    #[test]
    fn partition_is_required_refused_or_checked() {
        let s = DbtDeploymentType::Staging;
        assert_eq!(
            code(plan(&spec(PARTITIONED), &req(|_| {}), s, now())),
            "PartitionRequired"
        );
        let with = |k: &str| req(|r| r.partition = Some(k.into()));
        assert_eq!(
            code(plan(&spec(PLAIN), &with("2026-03-01"), s, now())),
            "PartitionNotSupported"
        );
        for bad in ["2025-12-31", "2026-03-11", "2026-3-1", "nope"] {
            assert_eq!(
                code(plan(&spec(PARTITIONED), &with(bad), s, now())),
                "PartitionInvalid",
                "{bad}"
            );
        }
        let ok = plan(&spec(PARTITIONED), &with("2026-03-10"), s, now())
            .ok()
            .unwrap();
        assert_eq!(ok.partition.as_deref(), Some("2026-03-10"));
    }

    #[test]
    fn full_refresh_on_production_needs_the_name_and_reaches_only_commands_that_take_it() {
        let fr = |c: Option<&str>| {
            req(|r| {
                r.full_refresh = Some(true);
                r.confirm = c.map(String::from);
            })
        };
        let prod = DbtDeploymentType::Production;
        assert_eq!(
            code(plan(&spec(PLAIN), &fr(None), prod, now())),
            "ConfirmationRequired"
        );
        assert_eq!(
            code(plan(&spec(PLAIN), &fr(Some("x")), prod, now())),
            "ConfirmationRequired"
        );
        let p = plan(&spec(PLAIN), &fr(Some("daily")), prod, now())
            .ok()
            .unwrap();
        assert_eq!(p.steps[0].command, "build --select tag:x --full-refresh");
        assert_eq!(p.steps[1].command, "test");
        assert!(plan(&spec(PLAIN), &fr(None), DbtDeploymentType::Staging, now()).is_ok());
    }

    #[test]
    fn vars_name_declared_inputs_and_stay_small() {
        let s = spec("name: v\ninputs:\n  - name: region\n    type: string\nsteps:\n  - id: a\n    type: dbt.build\n");
        let st = DbtDeploymentType::Staging;
        let v = |j: Value| req(|r| r.vars = Some(j));
        assert!(plan(&s, &v(serde_json::json!({"region": "eu"})), st, now()).is_ok());
        assert_eq!(
            code(plan(&s, &v(serde_json::json!({"other": 1})), st, now())),
            "InvalidVars"
        );
        assert_eq!(
            code(plan(&s, &v(serde_json::json!([1])), st, now())),
            "InvalidVars"
        );
        let big = serde_json::json!({"region": "x".repeat(MAX_VARS_BYTES)});
        assert_eq!(code(plan(&s, &v(big), st, now())), "InvalidVars");
    }

    #[test]
    fn a_step_the_runner_cannot_run_yet_is_refused_whole() {
        let s = spec("name: n\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: notify\n    params:\n      channel: ops\n");
        assert_eq!(
            code(plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now())),
            "KindNotSupported"
        );
    }
}
