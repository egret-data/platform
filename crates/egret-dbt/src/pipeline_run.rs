//! Run now (P4.4): what a request may start, and the run row it becomes.
//!
//! A pipeline run is a `dbt.job_runs` row without a job; its steps are the file's steps in run
//! order, each already turned into the dbt command the runner executes. The copy that runs is the
//! one stamped into the release the environment pins, never the branch.

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::{
    DbtDeploymentType, DbtInputType, DbtPipelineOverlap, DbtPipelineSpec, DbtRunPipelineRequest,
    DbtStepOnFailure, DbtStepType,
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

/// The default variable that carries the partition key to dbt (`var('egret_partition')`); a
/// pipeline renames it with `partition.partition_var`.
pub const PARTITION_VAR: &str = "egret_partition";

fn param_invalid(step: &str, key: &str, msg: String) -> DbtHttpError {
    DbtHttpError::design(
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "param_invalid",
        "a step param does not render",
        serde_json::json!({"step_id": step, "path": format!("params.{key}"), "message": msg}),
    )
}

/// 422 `macro_not_allowed`: a step of the plan runs a macro `egret.yml` does not list. The body
/// names the step and the rule, never an argument.
fn macro_not_allowed(step: &str) -> DbtHttpError {
    DbtHttpError::design(
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "macro_not_allowed",
        "a macro of the pipeline is not allowed",
        serde_json::json!({"step_id": step, "path": "params.macro", "message": pipeline_spec::NOT_LISTED}),
    )
}

/// The first step of `plan` that runs a macro `allowed` does not list.
pub fn unlisted_macro<'a>(plan: &'a Plan, allowed: &[String]) -> Option<&'a PlannedStep> {
    plan.steps.iter().find(|s| {
        crate::run_operation::macro_of(&s.command).is_some_and(|m| !allowed.iter().any(|a| a == m))
    })
}

/// Refuses a plan with a macro the project's `egret.yml` does not list (the policy is read now,
/// from the database; a plan with no `run-operation` step reads nothing).
pub async fn allow_macros(db: &Db, project: Uuid, plan: &Plan) -> DbtResult<()> {
    if !plan
        .steps
        .iter()
        .any(|s| crate::run_operation::macro_of(&s.command).is_some())
    {
        return Ok(());
    }
    let allowed = crate::gate_ops::allowed_macros(db, project).await?;
    match unlisted_macro(plan, &allowed) {
        Some(s) => refuse(macro_not_allowed(&s.step_id)),
        None => Ok(()),
    }
}

fn origin_templated(step: &str, msg: String) -> DbtHttpError {
    DbtHttpError::design(
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "http_url_origin_templated",
        "the origin of an http.request url is not a template",
        serde_json::json!({"step_id": step, "path": "params.url", "message": msg}),
    )
}

fn type_ok(t: DbtInputType, v: &Value) -> bool {
    match t {
        DbtInputType::String => v.is_string(),
        DbtInputType::Int => v.as_i64().is_some(),
        DbtInputType::Bool => v.is_boolean(),
    }
}

fn typed(spec: &DbtPipelineSpec, key: &str, v: &Value) -> bool {
    spec.inputs
        .iter()
        .find(|i| i.name == key)
        .is_some_and(|i| type_ok(i.input_type, v))
}

/// One step of the run, in run order.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedStep {
    pub step_id: String,
    pub step_type: String,
    pub label: Option<String>,
    /// What the runner executes, e.g. `build --select tag:daily`. For a `wait_asset` step, a
    /// description only: the runner waits instead of running it.
    pub command: String,
    /// `{"publish": [asset…]}` on a step that publishes assets, `{"asset", "partition",
    /// "timeout_s"}` on a `wait_asset` step (`partition` is the key to wait for, `""` when the
    /// pipeline is not partitioned).
    pub params: Option<Value>,
    /// `on_failure: continue`: the step failing does not make the run's error.
    pub continue_on_failure: bool,
}

/// What a request becomes once it is checked against the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub partition: Option<String>,
    pub full_refresh: bool,
    pub vars: Option<Value>,
    pub steps: Vec<PlannedStep>,
}

impl Plan {
    /// True when a step is of a kind only the engine runtime can run.
    pub fn needs_engine(&self) -> bool {
        self.steps
            .iter()
            .any(|s| DbtStepType::from_name(&s.step_type).is_some_and(|t| t.is_engine_kind()))
    }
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
        // Planned from `run_operation::command` before this is reached.
        DbtStepType::WaitAsset | DbtStepType::Notify | DbtStepType::DbtRunOperation => return None,
        // The engine kinds are refused as `kind_not_supported` until an executor exists.
        DbtStepType::SqlQuery
        | DbtStepType::HttpRequest
        | DbtStepType::WaitTime
        | DbtStepType::WaitSql
        | DbtStepType::WaitHttp
        | DbtStepType::WaitObject
        | DbtStepType::ScriptContainer => return None,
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
/// runner does not run yet, or a `notify` step on an unknown channel, is `kind_not_supported`.
pub fn plan(
    spec: &DbtPipelineSpec,
    req: &DbtRunPipelineRequest,
    env: DbtDeploymentType,
    now: DateTime<Utc>,
) -> DbtResult<Plan> {
    plan_with(spec, req, env, now, None)
}

/// [`plan`] with a selector that replaces the `select` of every dbt step (a backfill's
/// `select_override`).
pub fn plan_with(
    spec: &DbtPipelineSpec,
    req: &DbtRunPipelineRequest,
    env: DbtDeploymentType,
    now: DateTime<Utc>,
    select_override: Option<&str>,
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
    let pvar = spec
        .partition
        .as_ref()
        .and_then(|p| p.partition_var.as_deref())
        .unwrap_or(PARTITION_VAR);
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
                || m.contains_key(pvar)
                || serde_json::to_vec(m).map_or(true, |b| b.len() > MAX_VARS_BYTES)
                || !m.iter().all(|(k, v)| typed(spec, k, v))
            {
                return refuse(DbtHttpError::InvalidVars);
            }
            Some(Value::Object(m.clone()))
        }
        Some(_) => return refuse(DbtHttpError::InvalidVars),
    };
    // What dbt is given: the declared defaults, the request over them, then the partition key.
    let mut dbt_vars = serde_json::Map::new();
    for i in &spec.inputs {
        if let Some(d) = i.default.as_ref().filter(|d| type_ok(i.input_type, d)) {
            dbt_vars.insert(i.name.clone(), d.clone());
        }
    }
    if let Some(Value::Object(m)) = &vars {
        dbt_vars.extend(m.clone());
    }
    if let Some(p) = &partition {
        dbt_vars.insert(pvar.to_string(), Value::String(p.clone()));
    }
    if !dbt_vars.is_empty() && deploy_validate::vars_arg(&dbt_vars).is_err() {
        return refuse(DbtHttpError::InvalidVars);
    }
    let render_ctx = crate::pipeline_template::RenderCtx {
        partition: partition.as_deref().and_then(|k| {
            let tz = spec.partition.as_ref()?.timezone.parse().ok()?;
            Some((parse_day(k)?, tz))
        }),
        params: &dbt_vars,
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
        // The string params of the step, templates rendered.
        let sp = render_params(step, &render_ctx)?;
        // Where an `http.request` goes is written in the file: the rendered url keeps the origin
        // of the text it came from, whatever a value held, and a url with no `http(s)://`
        // origin at all is no url the step may call.
        if step.step_type == DbtStepType::HttpRequest {
            let raw = step.params.get("url").and_then(Value::as_str).unwrap_or("");
            let rendered = sp.get("url").and_then(Value::as_str).unwrap_or("");
            if let Err(m) = crate::pipeline_template::check_url_origin(raw, Some(rendered)) {
                return Err(ApiError::Domain(origin_templated(&step.id, m)));
            }
        }
        if step.step_type == DbtStepType::WaitAsset {
            let asset = sp.get("asset").and_then(Value::as_str);
            let condition = sp.get("condition").cloned();
            if asset.is_none() && condition.is_none() {
                return refuse(DbtHttpError::PipelineInvalid);
            }
            let previous = sp.get("partition").and_then(Value::as_str) == Some("previous");
            let key = match (&partition, previous) {
                (Some(k), true) => parse_day(k)
                    .and_then(|d| d.pred_opt())
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_default(),
                (Some(k), false) => k.clone(),
                (None, _) => String::new(),
            };
            let timeout_s = step
                .params
                .get("timeout_s")
                .and_then(Value::as_i64)
                .unwrap_or(3600);
            let mut planned = serde_json::json!({
                "partition": key, "timeout_s": timeout_s
            });
            if let Some(asset) = asset {
                planned["asset"] = Value::String(asset.to_string());
            }
            if let Some(condition) = condition {
                planned["condition"] = condition;
            }
            if let Some(soft) = sp.get("soft_fail") {
                planned["soft_fail"] = soft.clone();
            }
            let command = match asset {
                Some(asset) => format!("wait_asset {asset}"),
                None => "wait_asset".to_string(),
            };
            steps.push(PlannedStep {
                step_id: step.id.clone(),
                step_type: type_name(step.step_type),
                label: step.label.clone(),
                continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                command,
                params: Some(planned),
            });
            continue;
        }
        if step.step_type == DbtStepType::Notify {
            // Places and secrets are written as they are: read them from the raw params, not the
            // rendered copy (`{{` there is refused, even when rendering would have succeeded).
            let raw = &step.params;
            let channel = match raw.get("channel").and_then(Value::as_str) {
                Some(c @ ("email" | "slack" | "webhook")) => c,
                _ => return refuse(DbtHttpError::KindNotSupported),
            };
            for key in ["to", "url", "secret"] {
                if raw
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.contains("{{"))
                {
                    return refuse(DbtHttpError::PipelineInvalid);
                }
            }
            let when = match raw.get("when").and_then(Value::as_str) {
                None | Some("failure") => "failure",
                Some("success") => "success",
                Some("always") => "always",
                Some(_) => return refuse(DbtHttpError::PipelineInvalid),
            };
            let message = sp.get("message").and_then(Value::as_str);
            match channel {
                "email" => {
                    let Some(to) = raw
                        .get("to")
                        .and_then(Value::as_str)
                        .filter(|t| crate::pipeline_notify::valid_recipient(t))
                    else {
                        return refuse(DbtHttpError::PipelineInvalid);
                    };
                    steps.push(PlannedStep {
                        step_id: step.id.clone(),
                        step_type: type_name(step.step_type),
                        label: step.label.clone(),
                        continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                        command: "notify email".into(),
                        params: Some(serde_json::json!({
                            "channel": "email", "to": to, "when": when,
                            "message": message
                        })),
                    });
                }
                "slack" => {
                    let Some(to) = raw
                        .get("to")
                        .and_then(Value::as_str)
                        .filter(|t| crate::pipeline_notify::slack_channel_ok(t))
                    else {
                        return refuse(DbtHttpError::PipelineInvalid);
                    };
                    steps.push(PlannedStep {
                        step_id: step.id.clone(),
                        step_type: type_name(step.step_type),
                        label: step.label.clone(),
                        continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                        command: "notify slack".into(),
                        params: Some(serde_json::json!({
                            "channel": "slack", "to": to, "when": when,
                            "message": message
                        })),
                    });
                }
                "webhook" => {
                    let Some(url) = raw
                        .get("url")
                        .and_then(Value::as_str)
                        .filter(|u| crate::pipeline_notify::webhook_url_problem(u).is_none())
                    else {
                        return refuse(DbtHttpError::PipelineInvalid);
                    };
                    let secret = match raw.get("secret") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) if crate::pipeline_notify::secret_name_ok(s) => {
                            Some(s.as_str())
                        }
                        Some(_) => return refuse(DbtHttpError::PipelineInvalid),
                    };
                    steps.push(PlannedStep {
                        step_id: step.id.clone(),
                        step_type: type_name(step.step_type),
                        label: step.label.clone(),
                        continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                        command: "notify webhook".into(),
                        params: Some(serde_json::json!({
                            "channel": "webhook", "url": url,
                            "secret": secret, "when": when,
                            "message": message
                        })),
                    });
                }
                _ => unreachable!("channel was checked above"),
            }
            continue;
        }
        if step.step_type == DbtStepType::SqlQuery {
            // The connection and the catalog are the file's own words; the statement is the
            // planned one, with a `?` for each value and the values apart.
            let p = |k: &str| step.params.get(k).and_then(Value::as_str);
            let (Some(conn), Some(catalog), Some(sql), Some(t)) = (
                p("connection"),
                p("catalog"),
                sp.get("sql").and_then(Value::as_str),
                step.params.get("timeout_s").and_then(Value::as_i64),
            ) else {
                return refuse(DbtHttpError::PipelineInvalid);
            };
            let mut planned = serde_json::json!({
                "connection": conn, "catalog": catalog, "sql": sql, "timeout_s": t
            });
            if let Some(b) = sp.get(crate::pipeline_sql::BINDS_KEY) {
                planned[crate::pipeline_sql::BINDS_KEY] = b.clone();
            }
            steps.push(PlannedStep {
                step_id: step.id.clone(),
                step_type: type_name(step.step_type),
                label: step.label.clone(),
                continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                // The text of the statement stays out of the run's command line.
                command: format!("sql.query {conn}"),
                params: Some(planned),
            });
            continue;
        }
        if step.step_type == DbtStepType::DbtRunOperation {
            let name = sp.get("macro").and_then(Value::as_str).unwrap_or("");
            if !crate::run_operation::macro_ok(name) {
                return Err(ApiError::Domain(param_invalid(
                    &step.id,
                    "macro",
                    "macro must be a plain macro name".into(),
                )));
            }
            let args = match sp.get("args") {
                Some(Value::Object(m)) => m.clone(),
                None | Some(Value::Null) => serde_json::Map::new(),
                _ => {
                    return Err(ApiError::Domain(param_invalid(
                        &step.id,
                        "args",
                        "args must be an object".into(),
                    )))
                }
            };
            // The rendered values are checked again: a variable may hold anything.
            if let Err((suffix, why)) =
                crate::run_operation::check_args(&Value::Object(args.clone()))
            {
                return Err(ApiError::Domain(param_invalid(
                    &step.id,
                    &format!("args{suffix}"),
                    why,
                )));
            }
            let command = crate::run_operation::command(name, &args)
                .map_err(|m| ApiError::Domain(param_invalid(&step.id, "args", m)))?;
            steps.push(PlannedStep {
                step_id: step.id.clone(),
                step_type: type_name(step.step_type),
                label: step.label.clone(),
                continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                command,
                params: None,
            });
            continue;
        }
        if step.step_type.is_engine_kind() && crate::step_exec::available(step.step_type) {
            // The other engine kinds keep their params as written; the executor reads them.
            steps.push(PlannedStep {
                step_id: step.id.clone(),
                step_type: type_name(step.step_type),
                label: step.label.clone(),
                continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
                command: type_name(step.step_type),
                // The rendered params: a url's path or a script's commands carry their values.
                params: Some(Value::Object(
                    sp.as_object()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .collect(),
                )),
            });
            continue;
        }
        let Some(cmd) = command_of(step.step_type) else {
            return refuse(DbtHttpError::KindNotSupported);
        };
        let mut raw = cmd.to_string();
        for (flag, key) in [("--select", "select"), ("--exclude", "exclude")] {
            let v = match (key, select_override) {
                ("select", Some(o)) => Some(o),
                _ => sp.get(key).and_then(Value::as_str),
            };
            if let Some(v) = v {
                // The step is re-split on whitespace by `deploy_validate::step`, so a rendered
                // value with a space or a leading `-` would smuggle a flag (`--full-refresh`).
                if !deploy_validate::selector_ok(v) {
                    return Err(ApiError::Domain(param_invalid(
                        &step.id,
                        key,
                        "the value must be a selector: letters, digits and _ . : + @ * / , only"
                            .into(),
                    )));
                }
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
        let command = match deploy_validate::step_with_vars(&raw, &dbt_vars) {
            Ok(c) => c,
            Err(_) => return refuse(DbtHttpError::PipelineInvalid),
        };
        steps.push(PlannedStep {
            step_id: step.id.clone(),
            step_type: type_name(step.step_type),
            label: step.label.clone(),
            continue_on_failure: step.on_failure == DbtStepOnFailure::Continue,
            command,
            params: (!step.publish_assets.is_empty())
                .then(|| serde_json::json!({ "publish": step.publish_assets })),
        });
    }
    Ok(Plan {
        partition,
        full_refresh,
        vars,
        steps,
    })
}

/// The string params of a step with their `{{ }}` templates rendered. The text of a statement
/// (`sql` of `sql.query` and `wait.sql`) is never rendered: a value pasted into it is SQL, not a
/// value. Each `{{ variable }}` in it becomes a `?` and the values go to the engine apart from
/// the text, typed, under `sql_binds` (#1213); no run value can change the statement.
fn render_params(
    step: &egret_dbt_api::DbtPipelineStepDto,
    ctx: &crate::pipeline_template::RenderCtx<'_>,
) -> DbtResult<Value> {
    use crate::pipeline_template::{render, render_shell};
    let script = step.step_type == DbtStepType::ScriptContainer;
    let run_op = step.step_type == DbtStepType::DbtRunOperation;
    let one = |k: &str, v: &mut Value, shell: bool| -> DbtResult<()> {
        let Some(t) = v.as_str().filter(|t| t.contains("{{")) else {
            return Ok(());
        };
        let r = if shell {
            render_shell(t, ctx)
        } else {
            render(t, ctx)
        };
        match r {
            Ok(r) => *v = Value::String(r),
            Err(m) => return Err(ApiError::Domain(param_invalid(&step.id, k, m))),
        }
        Ok(())
    };
    let mut sp = step.params.clone();
    let statement = matches!(step.step_type, DbtStepType::SqlQuery | DbtStepType::WaitSql);
    let mut binds: Vec<crate::pipeline_bind::Bind> = Vec::new();
    if let Some(m) = sp.as_object_mut() {
        if statement {
            // The plan's own key: whatever a file wrote there is not kept.
            m.remove(crate::pipeline_sql::BINDS_KEY);
        }
        for (k, v) in m.iter_mut() {
            if k == "sql" && statement {
                if let Some(t) = v.as_str().filter(|t| t.contains("{{")) {
                    match crate::pipeline_bind::compile(t, ctx) {
                        Ok((text, b)) => {
                            *v = Value::String(text);
                            binds = b;
                        }
                        Err(m) => return Err(ApiError::Domain(param_invalid(&step.id, k, m))),
                    }
                }
                continue;
            }
            // A run-operation names its macro in the file: no value picks the macro. Its args
            // are rendered one level down (a value, or an item of a list), never a secret.
            if run_op && k == "macro" {
                continue;
            }
            if run_op && k == "args" {
                let msg = "secret() cannot be used in a run_operation";
                let each = |name: &str, x: &mut Value| -> DbtResult<()> {
                    if x.as_str()
                        .is_some_and(crate::pipeline_template::holds_secret_call)
                    {
                        return Err(ApiError::Domain(param_invalid(
                            &step.id,
                            &format!("args.{name}"),
                            msg.into(),
                        )));
                    }
                    one(&format!("args.{name}"), x, false)
                };
                if let Value::Object(o) = v {
                    for (name, x) in o.iter_mut() {
                        match x {
                            Value::Array(a) => {
                                for y in a.iter_mut() {
                                    each(name, y)?;
                                }
                            }
                            _ => each(name, x)?,
                        }
                    }
                }
                continue;
            }
            // The image is the one thing a script step runs that a value must not choose.
            if script && k == "image" {
                continue;
            }
            // A script step takes variables one level down, in the two places it has text:
            // each line of `commands` (one shell word per value) and each value of `env`.
            // Anything deeper, and any other list or object, goes out as the file wrote it.
            if script && (k == "commands" || k == "env") {
                match v {
                    Value::Array(a) if k == "commands" => {
                        for x in a.iter_mut() {
                            one(k, x, true)?;
                        }
                    }
                    Value::Object(o) if k == "env" => {
                        for x in o.values_mut() {
                            one(k, x, false)?;
                        }
                    }
                    _ => {}
                }
                continue;
            }
            one(k, v, false)?;
        }
        if !binds.is_empty() {
            m.insert(
                crate::pipeline_sql::BINDS_KEY.into(),
                Value::Array(
                    binds
                        .iter()
                        .map(crate::pipeline_bind::Bind::to_json)
                        .collect(),
                ),
            );
        }
    }
    Ok(sp)
}

/// Who a run is recorded as started by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunBy {
    User(Uuid),
    /// The hidden flow of a schedule trigger (`triggered_kind = 'schedule'`, no user, no audit).
    Schedule,
    /// A run another pipeline's published asset asked for (`triggered_kind = 'asset'`).
    Asset,
}

/// Why a run was not created.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// `on_overlap: skip` and the pipeline already has an active run in the environment (a
    /// partitioned run is held to its own key instead).
    Overlap,
    /// The partition already has an active run.
    PartitionRunning,
    /// An asset trigger for this partition already started a run (the dedupe index).
    AlreadyTriggered,
}

/// What a rerun needs to know about the run it repeats.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RerunSource {
    pub environment: Uuid,
    /// `None` for a job run or a CI run: not a pipeline run.
    pub pipeline: Option<String>,
    pub partition: Option<String>,
    pub vars: Option<Value>,
    pub status: String,
    pub release_id: Option<Uuid>,
    /// Set on a run a backfill started; its own endpoints rerun it.
    pub backfill_id: Option<Uuid>,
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

    /// The run a rerun repeats, if the project has it.
    pub async fn source(&self, project: Uuid, run: Uuid) -> DbtResult<Option<RerunSource>> {
        sqlx::query_as(
            "SELECT environment_id AS environment, pipeline_name AS pipeline, \
             partition_key AS partition, vars, status, release_id, backfill_id \
             FROM dbt.job_runs WHERE id = $1 AND project_id = $2",
        )
        .bind(run)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// The ids of the steps of a run that finished well.
    pub async fn succeeded_steps(&self, run: Uuid) -> DbtResult<Vec<String>> {
        sqlx::query_scalar(
            "SELECT step_id FROM dbt.job_run_steps \
             WHERE run_id = $1 AND status = 'success' AND step_id IS NOT NULL",
        )
        .bind(run)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Creates the queued run and its steps. One transaction under a lock per environment and
    /// pipeline, so two requests that race are told apart, not both let through. `retry_of` is
    /// written by the same insert: a rerun never exists without it, and a refused one leaves
    /// nothing behind.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        project: Uuid,
        env: Uuid,
        name: &str,
        on_overlap: DbtPipelineOverlap,
        plan: &Plan,
        by: RunBy,
        retry_of: Option<Uuid>,
        asset: Option<&str>,
    ) -> DbtResult<Result<Uuid, Refused>> {
        self.create_on(
            false, project, env, name, on_overlap, plan, by, retry_of, asset,
        )
        .await
    }

    /// [`create`](Self::create) for a run the engine will drive (R1.5 PR 5b) when `engine`: the
    /// row is `executor = 'engine'` and stays `queued` (the JobRunner leaves it alone) until the
    /// execution started for it binds it (`StartRun`, [`RunRepo::engine_bind`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_on(
        &self,
        engine: bool,
        project: Uuid,
        env: Uuid,
        name: &str,
        on_overlap: DbtPipelineOverlap,
        plan: &Plan,
        by: RunBy,
        retry_of: Option<Uuid>,
        asset: Option<&str>,
    ) -> DbtResult<Result<Uuid, Refused>> {
        self.create_with(
            project, env, name, on_overlap, plan, by, retry_of, asset, None, None, engine,
        )
        .await
    }

    /// [`create_on`](Self::create_on) for an `asset` trigger carrying a condition: the run stores
    /// the satisfied-leaf snapshot in `triggered_condition` and the dedupe index (with
    /// `ON CONFLICT DO NOTHING`) lets only one run exist per (environment, pipeline, partition).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_asset_triggered(
        &self,
        engine: bool,
        project: Uuid,
        env: Uuid,
        name: &str,
        on_overlap: DbtPipelineOverlap,
        plan: &Plan,
        asset: &str,
        condition: &Value,
    ) -> DbtResult<Result<Uuid, Refused>> {
        self.create_with(
            project,
            env,
            name,
            on_overlap,
            plan,
            RunBy::Asset,
            None,
            Some(asset),
            Some(condition),
            None,
            engine,
        )
        .await
    }

    /// [`create`](Self::create) for a run a workflow execution drives (R1.5 PR 5a, `execution`):
    /// the run is born `running` with `executor = 'engine'`, so the JobRunner never sees it as
    /// queued. The overlap and partition rules are the same.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_for_engine(
        &self,
        project: Uuid,
        env: Uuid,
        name: &str,
        on_overlap: DbtPipelineOverlap,
        plan: &Plan,
        by: RunBy,
        execution: Uuid,
    ) -> DbtResult<Result<Uuid, Refused>> {
        self.create_with(
            project,
            env,
            name,
            on_overlap,
            plan,
            by,
            None,
            None,
            None,
            Some(execution),
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_with(
        &self,
        project: Uuid,
        env: Uuid,
        name: &str,
        on_overlap: DbtPipelineOverlap,
        plan: &Plan,
        by: RunBy,
        retry_of: Option<Uuid>,
        asset: Option<&str>,
        condition: Option<&Value>,
        execution: Option<Uuid>,
        engine: bool,
    ) -> DbtResult<Result<Uuid, Refused>> {
        if !engine && plan.needs_engine() {
            return Err(ApiError::Domain(DbtHttpError::EngineRuntimeRequired));
        }
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let builds = plan
            .steps
            .iter()
            .any(|st| crate::wap::pipeline_step_builds_models(Some(&st.step_type), &st.command));
        if builds {
            let wap_on: bool = sqlx::query_scalar(
                "SELECT COALESCE((e.wap->>'enabled')::boolean, false) FROM dbt.environments e \
                  WHERE e.id = $1 AND e.project_id = $2",
            )
            .bind(env)
            .bind(project)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?
            .unwrap_or(false);
            if wap_on {
                return Err(ApiError::Domain(DbtHttpError::WapBuildRefused));
            }
        }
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
        const INSERT_RUN: &str = "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, partition_key, \
             triggered_kind, triggered_user, release_id, git_sha, vars, full_refresh, retry_of, \
             triggered_asset, triggered_condition, executor, workflow_execution_id, status, started_at, claimed_by) \
             SELECT $1, $2, $3, $4, $9, $5, e.release_id, \
               (SELECT r.sha FROM dbt.releases r WHERE r.id = e.release_id), $6, $7, $8, $10, $13, \
               CASE WHEN $11::uuid IS NULL AND NOT $12 THEN 'jobrunner' ELSE 'engine' END, $11, \
               CASE WHEN $11::uuid IS NULL THEN 'queued' ELSE 'running' END, \
               CASE WHEN $11::uuid IS NULL THEN NULL ELSE now() END, \
               CASE WHEN $11::uuid IS NULL THEN NULL ELSE 'engine' END \
             FROM dbt.environments e WHERE e.id = $2 AND e.project_id = $1 RETURNING id";
        const INSERT_RUN_CONFLICT: &str = "INSERT INTO dbt.job_runs (project_id, environment_id, pipeline_name, partition_key, \
             triggered_kind, triggered_user, release_id, git_sha, vars, full_refresh, retry_of, \
             triggered_asset, triggered_condition, executor, workflow_execution_id, status, started_at, claimed_by) \
             SELECT $1, $2, $3, $4, $9, $5, e.release_id, \
               (SELECT r.sha FROM dbt.releases r WHERE r.id = e.release_id), $6, $7, $8, $10, $13, \
               CASE WHEN $11::uuid IS NULL AND NOT $12 THEN 'jobrunner' ELSE 'engine' END, $11, \
               CASE WHEN $11::uuid IS NULL THEN 'queued' ELSE 'running' END, \
               CASE WHEN $11::uuid IS NULL THEN NULL ELSE now() END, \
               CASE WHEN $11::uuid IS NULL THEN NULL ELSE 'engine' END \
             FROM dbt.environments e WHERE e.id = $2 AND e.project_id = $1 \
             ON CONFLICT DO NOTHING RETURNING id";
        let sql = if condition.is_some() {
            INSERT_RUN_CONFLICT
        } else {
            INSERT_RUN
        };
        let id: Option<Uuid> = sqlx::query_scalar(sql)
            .bind(project)
            .bind(env)
            .bind(name)
            .bind(&plan.partition)
            .bind(match by {
                RunBy::User(u) => Some(u),
                RunBy::Schedule | RunBy::Asset => None,
            })
            .bind(&plan.vars)
            .bind(plan.full_refresh)
            .bind(retry_of)
            .bind(match by {
                RunBy::User(_) => "user",
                RunBy::Schedule => "schedule",
                RunBy::Asset => "asset",
            })
            .bind(asset)
            .bind(execution)
            .bind(engine)
            .bind(condition)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(id) = id else {
            if condition.is_some() {
                return Ok(Err(Refused::AlreadyTriggered));
            }
            return Err(internal(sqlx::Error::RowNotFound));
        };
        for (i, s) in plan.steps.iter().enumerate() {
            sqlx::query(
                "INSERT INTO dbt.job_run_steps (run_id, idx, command, step_id, step_type, label, params, \
                 continue_on_failure) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(id)
            .bind(i as i32)
            .bind(&s.command)
            .bind(&s.step_id)
            .bind(&s.step_type)
            .bind(&s.label)
            .bind(&s.params)
            .bind(s.continue_on_failure)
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

    const RUNOP: &str = "name: n\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\ninputs:\n  - name: t\n    type: string\n    default: a1\nsteps:\n  - id: m\n    type: dbt.run_operation\n    params:\n      macro: iceberg_maintenance\n      args:\n        retention_days: 7\n        day: \"{{ ds }}\"\n        tables: [orders, \"{{ params.t }}\"]\n        dry_run: false\n";

    fn plan_runop(yaml: &str, t: &str) -> DbtResult<Plan> {
        plan(
            &spec(yaml),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.vars = Some(serde_json::json!({ "t": t }));
                r.full_refresh = None;
            }),
            DbtDeploymentType::Staging,
            now(),
        )
    }

    /// QA A11: a macro is allowed by its exact name only: `purge` does not allow `purge_all`
    /// (or the other way round), and an empty list allows nothing.
    #[test]
    fn unlisted_macro_matches_the_exact_name_only() {
        let plan_of = |m: &str| Plan {
            partition: None,
            full_refresh: false,
            vars: None,
            steps: vec![
                PlannedStep {
                    step_id: "b".into(),
                    step_type: "dbt.build".into(),
                    label: None,
                    command: "build".into(),
                    params: None,
                    continue_on_failure: false,
                },
                PlannedStep {
                    step_id: "m".into(),
                    step_type: "dbt.run_operation".into(),
                    label: None,
                    command: format!("run-operation {m}"),
                    params: None,
                    continue_on_failure: false,
                },
            ],
        };
        let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let id = |p: &Plan, l: &[&str]| unlisted_macro(p, &list(l)).map(|s| s.step_id.clone());
        assert_eq!(id(&plan_of("purge"), &["purge"]), None);
        assert_eq!(id(&plan_of("purge"), &["purge_all"]), Some("m".into()));
        assert_eq!(id(&plan_of("purge_all"), &["purge"]), Some("m".into()));
        assert_eq!(
            id(&plan_of("purge"), &["pur", "purge_old", "urge"]),
            Some("m".into())
        );
        assert_eq!(id(&plan_of("purge"), &[]), Some("m".into()), "empty list");
        assert_eq!(id(&plan_of("purge"), &["other", "purge"]), None);
        // A plan with no macro step is never refused, whatever the list.
        let mut none = plan_of("purge");
        none.steps.pop();
        assert_eq!(id(&none, &[]), None);
    }

    #[test]
    fn a_run_operation_is_planned_as_one_command_with_rendered_args() {
        let p = plan_runop(RUNOP, "cust").ok().unwrap();
        let s = &p.steps[0];
        assert_eq!(s.step_type, "dbt.run_operation");
        assert_eq!(
            s.command,
            "run-operation iceberg_maintenance --args {\"day\":\"2026-03-01\",\"dry_run\":false,\"retention_days\":7,\"tables\":[\"orders\",\"cust\"]}"
        );
        assert!(s.params.is_none());
        // One token for every reader that splits on whitespace.
        assert_eq!(s.command.split_whitespace().count(), 4);
        // It never takes the flags of the other dbt steps.
        assert!(!s.command.contains("--select") && !s.command.contains("--vars"));
    }

    #[test]
    fn a_run_operation_does_not_take_a_full_refresh_a_select_or_the_run_vars() {
        let p = plan_with(
            &spec(RUNOP),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.full_refresh = Some(true);
                r.vars = Some(serde_json::json!({"t": "x"}));
            }),
            DbtDeploymentType::Staging,
            now(),
            Some("tag:nightly"),
        );
        // A full refresh on staging may be refused by name; either way no flag is added.
        if let Ok(p) = p {
            let c = &p.steps[0].command;
            assert!(
                !c.contains("full-refresh") && !c.contains("--select"),
                "{c}"
            );
        }
        let p = plan_with(
            &spec(RUNOP),
            &req(|r| r.partition = Some("2026-03-01".into())),
            DbtDeploymentType::Staging,
            now(),
            Some("tag:nightly"),
        )
        .ok()
        .unwrap();
        assert!(!p.steps[0].command.contains("tag:nightly"));
    }

    #[test]
    fn a_run_operation_rendered_arg_that_is_not_a_plain_value_is_refused_without_echoing_it() {
        for v in ["a}b", "{x", "a\nb", "a\tb", "x\u{0}"] {
            let c = code(plan_runop(RUNOP, v));
            assert!(c.contains("param_invalid"), "{v:?}: {c}");
            assert!(
                !c.contains(v) || v.chars().all(|c| c.is_ascii_graphic() && c != '"'),
                "{c}"
            );
        }
        // Too long a string, from a run variable.
        let c = code(plan_runop(RUNOP, &"x".repeat(1025)));
        assert!(
            c.contains("param_invalid") && !c.contains(&"x".repeat(50)),
            "{c}"
        );
        // A leading dash and YAML-like text are only text inside JSON.
        for v in ["-x", "--args", "yes", "null", "a: b"] {
            let p = plan_runop(RUNOP, v).ok().unwrap();
            assert_eq!(p.steps[0].command.split_whitespace().count(), 4, "{v}");
        }
    }

    #[test]
    fn a_secret_call_in_run_operation_args_is_refused_at_plan() {
        let y = RUNOP.replace(
            "retention_days: 7",
            "retention_days: \"{{ secret('tok') }}\"",
        );
        let c = code(plan_runop(&y, "a"));
        assert!(
            c.contains("param_invalid") && c.contains("args.retention_days"),
            "{c}"
        );
        assert!(!c.contains("tok"), "{c}");
        assert!(c.contains("secret() cannot be used"), "{c}");
        let y = RUNOP.replace("tables: [orders,", "tables: [\"{{ secret('tok') }}\",");
        assert!(code(plan_runop(&y, "a")).contains("param_invalid"));
    }

    #[test]
    fn a_run_operation_macro_is_never_rendered_and_must_be_a_plain_name() {
        for m in ["{{ params.t }}", "a.b", "A", "x y", ""] {
            let y = RUNOP.replace("iceberg_maintenance", &format!("\"{m}\""));
            let c = code(plan_runop(&y, "iceberg_maintenance"));
            assert!(c.contains("param_invalid"), "{m:?}: {c}");
        }
    }

    #[test]
    fn the_text_of_a_statement_is_bound_not_rendered_but_a_url_is() {
        let params = serde_json::Map::from_iter([(
            "x".to_string(),
            serde_json::json!("'; drop table t; --"),
        )]);
        let ctx = crate::pipeline_template::RenderCtx {
            partition: None,
            params: &params,
        };
        let sp_of = |ty: &str, p: &str| {
            let y = format!("name: n\ninputs:\n  - name: x\n    type: string\nsteps:\n  - id: s\n    type: {ty}\n    params: {p}\n");
            let spec = spec(&y);
            render_params(&spec.steps[0], &ctx).ok().unwrap()
        };
        for ty in ["sql.query", "wait.sql"] {
            let sp = sp_of(
                ty,
                r#"{connection: c, catalog: hive, sql: "select {{ params.x }}", timeout_s: 60, interval_s: 30}"#,
            );
            assert_eq!(sp["sql"], "select ?", "{ty}");
            assert_eq!(
                sp["sql_binds"],
                serde_json::json!([{"t": "text", "v": "'; drop table t; --"}]),
                "{ty}"
            );
        }
        // Another param of the same step is still rendered, and so is a url.
        let sp = sp_of(
            "sql.query",
            r#"{connection: "{{ params.x }}", catalog: hive, sql: "select 1", timeout_s: 60}"#,
        );
        assert_eq!(sp["connection"], "'; drop table t; --");
        let sp = sp_of(
            "http.request",
            r#"{method: GET, url: "https://a.test/{{ params.x }}", timeout_s: 30}"#,
        );
        assert_eq!(sp["url"], "https://a.test/'; drop table t; --");
    }

    const SCRIPT: &str = "name: n\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\ninputs:\n  - name: t\n    type: string\n    default: a1\nsteps:\n  - id: s\n    type: script.container\n    params:\n      image: python:3.12\n      commands: [\"echo {{ ds }} {{ params.t }}\", \"echo plain\"]\n      env:\n        D: \"{{ ds }}\"\n        T: \"{{ params.t }}\"\n        S: \"{{ secret('tok') }}\"\n      timeout_s: 600\n";

    fn plan_script(t: &str) -> DbtResult<Plan> {
        plan(
            &spec(SCRIPT),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.vars = Some(serde_json::json!({ "t": t }));
            }),
            DbtDeploymentType::Staging,
            now(),
        )
    }

    #[test]
    fn a_script_step_is_planned_with_its_commands_and_env_rendered() {
        let p = plan_script("x_1").ok().unwrap();
        let sp = p.steps[0].params.as_ref().unwrap();
        assert_eq!(
            sp["commands"],
            serde_json::json!(["echo 2026-03-01 x_1", "echo plain"])
        );
        assert_eq!(sp["env"]["D"], "2026-03-01");
        assert_eq!(sp["env"]["T"], "x_1");
        // A `secret()` call is kept as the file wrote it: the step opens it.
        assert_eq!(sp["env"]["S"], "{{ secret('tok') }}");
        assert_eq!(sp["image"], "python:3.12");
    }

    #[test]
    fn a_value_with_a_shell_character_is_refused_in_a_command_but_not_in_env() {
        for v in [
            "a; rm -rf /",
            "$(id)",
            "a b",
            "`id`",
            "a|b",
            "a\nb",
            "",
            "a>b",
            "'x'",
        ] {
            let c = code(plan_script(v));
            assert!(
                c.contains("param_invalid") || c.contains("ParamInvalid"),
                "{v:?}: {c}"
            );
        }
        // The same value is fine as an env value of another step: env is never shell text.
        let env_only = SCRIPT.replace("echo {{ ds }} {{ params.t }}", "echo hi");
        let p = plan(
            &spec(&env_only),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.vars = Some(serde_json::json!({"t": "a; rm -rf /"}));
            }),
            DbtDeploymentType::Staging,
            now(),
        )
        .ok()
        .unwrap();
        assert_eq!(
            p.steps[0].params.as_ref().unwrap()["env"]["T"],
            "a; rm -rf /"
        );
        // A brace is refused everywhere (it could spell a `secret()` call).
        let c = code(plan(
            &spec(&env_only),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.vars = Some(serde_json::json!({"t": "{{ secret('tok') }}"}));
            }),
            DbtDeploymentType::Staging,
            now(),
        ));
        assert!(c.to_lowercase().contains("param"), "{c}");
    }

    fn refused(v: &str) -> bool {
        let c = code(plan_script(v));
        c.contains("param_invalid") || c.contains("ParamInvalid")
    }

    /// One case per character: a value is one shell word, so each of these must be refused
    /// alone, in front of and behind letters.
    #[test]
    fn each_shell_special_character_is_refused_in_a_command_on_its_own() {
        for ch in [
            '*', '?', '~', '#', '!', '&', '(', ')', '<', '>', '\\', '"', '\'', '`', '$', ';', '|',
            ' ', '\t', '\n', '\r', '[', ']', '{', '}', '^',
        ] {
            for v in [
                ch.to_string(),
                format!("a{ch}"),
                format!("{ch}a"),
                format!("a{ch}b"),
            ] {
                assert!(refused(&v), "{v:?} went into a command");
            }
        }
        // Letters and digits beyond ASCII are not shell-safe either.
        for v in ["é", "aé", "日本", "٣", "ǅ", "a\u{200b}b"] {
            assert!(refused(v), "{v:?} went into a command");
        }
    }

    #[test]
    fn the_characters_a_command_value_may_hold_are_each_accepted() {
        for ch in "_.:+@/=,%-azAZ09".chars() {
            let v = format!("a{ch}b");
            let p = plan_script(&v)
                .ok()
                .unwrap_or_else(|| panic!("{v:?} refused"));
            assert_eq!(
                p.steps[0].params.as_ref().unwrap()["commands"][0],
                format!("echo 2026-03-01 {v}")
            );
        }
    }

    #[test]
    fn a_value_that_starts_with_a_dash_is_refused_in_a_command_so_it_is_never_an_option() {
        for v in ["--config=/x", "-o/tmp/x", "-1", "-", "--"] {
            assert!(refused(v), "{v:?} went into a command");
        }
        // A dash inside, and a dash in env, are fine.
        assert!(!refused("a-b"));
        let env_only = SCRIPT.replace("echo {{ ds }} {{ params.t }}", "echo hi");
        let p = plan(
            &spec(&env_only),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.vars = Some(serde_json::json!({"t": "--config=/x"}));
            }),
            DbtDeploymentType::Staging,
            now(),
        )
        .ok()
        .unwrap();
        assert_eq!(
            p.steps[0].params.as_ref().unwrap()["env"]["T"],
            "--config=/x"
        );
    }

    #[test]
    fn the_image_and_other_nested_values_of_a_script_step_are_not_rendered() {
        let params = serde_json::Map::from_iter([("x".to_string(), serde_json::json!("v"))]);
        let ctx = crate::pipeline_template::RenderCtx {
            partition: None,
            params: &params,
        };
        let s = spec("name: n\ninputs:\n  - name: x\n    type: string\nsteps:\n  - id: s\n    type: script.container\n    params:\n      image: \"r/{{ params.x }}\"\n      commands: [\"echo {{ params.x }}\"]\n      labels: [\"{{ params.x }}\"]\n      env: {A: {B: \"{{ params.x }}\"}}\n      timeout_s: 60\n");
        let sp = render_params(&s.steps[0], &ctx).ok().unwrap();
        assert_eq!(sp["image"], "r/{{ params.x }}");
        assert_eq!(sp["commands"][0], "echo v");
        assert_eq!(sp["labels"][0], "{{ params.x }}");
        // Only a text value of `env` is rendered, one level down and no further.
        assert_eq!(sp["env"]["A"]["B"], "{{ params.x }}");
    }

    #[test]
    fn a_planned_http_url_holds_the_rendered_value() {
        let s = spec("name: n\ninputs:\n  - name: p\n    type: string\n    default: a\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: \"https://example.com/v/{{ params.p }}\"\n      timeout_s: 30\n");
        let r = req(|r| r.vars = Some(serde_json::json!({"p": "z9"})));
        let p = plan(&s, &r, DbtDeploymentType::Staging, now()).unwrap();
        assert_eq!(
            p.steps[0].params.as_ref().unwrap()["url"],
            "https://example.com/v/z9"
        );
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
    fn wait_asset_names_the_partition_it_waits_for() {
        let yaml = |p: &str| {
            format!("name: p\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      partition: {p}\n  - id: a\n    type: dbt.build\n    after: [w]\n    publish_assets: [mart.daily]\n")
        };
        let with = |p: &str| {
            plan(
                &spec(&yaml(p)),
                &req(|r| r.partition = Some("2026-03-01".into())),
                DbtDeploymentType::Staging,
                now(),
            )
            .ok()
            .unwrap()
        };
        let same = with("same");
        assert_eq!(
            same.steps[0].params.as_ref().unwrap()["partition"],
            "2026-03-01"
        );
        assert_eq!(
            same.steps[1].params.as_ref().unwrap()["publish"][0],
            "mart.daily"
        );
        let prev = with("previous");
        assert_eq!(
            prev.steps[0].params.as_ref().unwrap()["partition"],
            "2026-02-28"
        );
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

    const TYPED: &str = "name: v\ninputs:\n  - name: region\n    type: string\n    default: eu\n  - name: days\n    type: int\n  - name: dry\n    type: bool\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n  - id: f\n    type: dbt.source_freshness\n";

    fn run_with(vars: Value, partition: Option<&str>) -> DbtResult<Plan> {
        plan(
            &spec(TYPED),
            &req(|r| {
                r.vars = Some(vars);
                r.partition = Some(partition.unwrap_or("2026-03-01").into());
            }),
            DbtDeploymentType::Staging,
            now(),
        )
    }

    #[test]
    fn a_value_of_the_wrong_type_is_refused() {
        for bad in [
            serde_json::json!({"days": "7"}),
            serde_json::json!({"days": 1.5}),
            serde_json::json!({"dry": "true"}),
            serde_json::json!({"region": 1}),
            serde_json::json!({"region": null}),
            serde_json::json!({"region": ["eu"]}),
            serde_json::json!({"egret_partition": "2026-01-01"}),
        ] {
            assert_eq!(code(run_with(bad.clone(), None)), "InvalidVars", "{bad}");
        }
    }

    #[test]
    fn vars_reach_dbt_as_one_argument_with_defaults_and_the_partition() {
        let nasty = "x y';\"$(id)`\n\t\u{a0}";
        let p = run_with(
            serde_json::json!({"days": 7, "dry": false, "region": nasty}),
            None,
        )
        .ok()
        .unwrap();
        let cmd = &p.steps[0].command;
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        assert_eq!(parts[..2], ["build", "--vars"], "{cmd}");
        assert_eq!(parts.len(), 3, "the JSON is one token: {cmd}");
        let got: Value = serde_json::from_str(parts[2]).unwrap();
        assert_eq!(
            got,
            serde_json::json!({"days": 7, "dry": false, "region": nasty, "egret_partition": "2026-03-01"})
        );
        // The default applies when the request does not say.
        let p = run_with(serde_json::json!({}), Some("2026-03-02"))
            .ok()
            .unwrap();
        let got: Value =
            serde_json::from_str(p.steps[0].command.split_whitespace().nth(2).unwrap()).unwrap();
        assert_eq!(
            got,
            serde_json::json!({"region": "eu", "egret_partition": "2026-03-02"})
        );
        // source freshness takes no --vars.
        assert_eq!(p.steps[1].command, "source freshness");
        // What the run records is what the caller sent, not the defaults.
        assert_eq!(p.vars, Some(serde_json::json!({})));
    }

    #[test]
    fn an_email_notify_step_is_planned_with_its_recipient_and_when() {
        let s = spec("name: n\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: ops@example.test\n      message: hi\n");
        let p = plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now()).unwrap();
        assert_eq!(p.steps[1].step_type, "notify");
        assert_eq!(
            p.steps[1].params,
            Some(
                serde_json::json!({"channel": "email", "to": "ops@example.test",
                                    "when": "failure", "message": "hi"})
            )
        );
    }

    #[test]
    fn a_notify_step_keeps_its_when_mode() {
        let planned = |when: Option<&str>| {
            let line = when.map_or_else(String::new, |w| format!("      when: {w}\n"));
            let yaml = format!(
                "name: n\nsteps:\n  - id: b\n    type: notify\n    params:\n      channel: email\n      to: ops@example.test\n{line}"
            );
            let s = spec(&yaml);
            plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now())
                .ok()
                .map(|p| {
                    p.steps[0]
                        .params
                        .as_ref()
                        .and_then(|v| v["when"].as_str().map(str::to_string))
                })
        };
        assert_eq!(planned(None), Some(Some("failure".into())));
        assert_eq!(planned(Some("failure")), Some(Some("failure".into())));
        assert_eq!(planned(Some("success")), Some(Some("success".into())));
        assert_eq!(planned(Some("always")), Some(Some("always".into())));
        assert_eq!(planned(Some("sometimes")), None);
    }

    #[test]
    fn an_email_notify_step_without_a_recipient_is_invalid() {
        let s = spec(
            "name: n\nsteps:\n  - id: b\n    type: notify\n    params:\n      channel: email\n",
        );
        assert_eq!(
            code(plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now())),
            "PipelineInvalid"
        );
    }

    #[test]
    fn a_slack_notify_step_plans_its_channel_recipient_and_rendered_message() {
        let s = spec("name: n\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: \"#data-alerts\"\n      message: \"daily for {{ ds }}\"\n");
        let r = req(|r| r.partition = Some("2026-03-01".into()));
        let p = plan(&s, &r, DbtDeploymentType::Staging, now()).unwrap();
        assert_eq!(p.steps[1].command, "notify slack");
        assert_eq!(
            p.steps[1].params,
            Some(serde_json::json!({"channel": "slack", "to": "#data-alerts",
                "when": "failure", "message": "daily for 2026-03-01"}))
        );
    }

    #[test]
    fn a_webhook_notify_step_plans_the_secret_name_not_its_value() {
        let s = spec("name: n\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://hooks.example.test/egret/daily\n      secret: PAGER_SIGNING_KEY\n      message: hi\n");
        let p = plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now()).unwrap();
        assert_eq!(p.steps[1].command, "notify webhook");
        assert_eq!(
            p.steps[1].params,
            Some(serde_json::json!({"channel": "webhook",
                "url": "https://hooks.example.test/egret/daily",
                "secret": "PAGER_SIGNING_KEY", "when": "failure", "message": "hi"}))
        );
    }

    #[test]
    fn notify_plan_refuses_bad_channel_url_template_secret_and_when() {
        let teams = spec(
            "name: n\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: teams\n",
        );
        assert_eq!(
            code(plan(
                &teams,
                &req(|_| {}),
                DbtDeploymentType::Staging,
                now()
            )),
            "KindNotSupported"
        );
        let http = spec("name: n\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: webhook\n      url: http://hooks.example.test/x\n");
        assert_eq!(
            code(plan(&http, &req(|_| {}), DbtDeploymentType::Staging, now())),
            "PipelineInvalid"
        );
        let templ = spec("name: n\ninputs:\n  - name: c\n    type: string\n    default: \"#ops\"\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: slack\n      to: \"{{ params.c }}\"\n");
        let r = req(|r| r.vars = Some(serde_json::json!({"c": "#ops"})));
        assert_eq!(
            code(plan(&templ, &r, DbtDeploymentType::Staging, now())),
            "PipelineInvalid"
        );
        let bad_secret = spec("name: n\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: webhook\n      url: https://hooks.example.test/x\n      secret: \"bad name\"\n");
        assert_eq!(
            code(plan(
                &bad_secret,
                &req(|_| {}),
                DbtDeploymentType::Staging,
                now()
            )),
            "PipelineInvalid"
        );
        let success = spec("name: n\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: email\n      to: ops@example.test\n      when: success\n");
        let p = plan(&success, &req(|_| {}), DbtDeploymentType::Staging, now()).unwrap();
        assert_eq!(p.steps[0].params.as_ref().unwrap()["when"], "success");
        let sometimes = spec("name: n\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: email\n      to: ops@example.test\n      when: sometimes\n");
        assert_eq!(
            code(plan(
                &sometimes,
                &req(|_| {}),
                DbtDeploymentType::Staging,
                now()
            )),
            "PipelineInvalid"
        );
    }

    #[test]
    fn a_wait_time_and_an_http_request_step_are_planned_with_their_params() {
        let s = spec("name: n\nsteps:\n  - id: w\n    type: wait.time\n    params:\n      duration_s: 60\n      timeout_s: 3600\n  - id: h\n    type: http.request\n    after: [w]\n    params:\n      method: GET\n      url: https://example.com/x\n      timeout_s: 30\n");
        let p = plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now()).unwrap();
        assert_eq!(p.steps[0].step_type, "wait.time");
        assert_eq!(p.steps[1].step_type, "http.request");
        assert_eq!(
            p.steps[1].params,
            Some(
                serde_json::json!({"method": "GET", "url": "https://example.com/x", "timeout_s": 30})
            )
        );
    }

    #[test]
    fn a_step_the_runner_cannot_run_yet_is_refused_whole() {
        let s = spec("name: n\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: notify\n    params:\n      channel: ops\n");
        assert_eq!(
            code(plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now())),
            "KindNotSupported"
        );
    }

    #[test]
    fn an_http_url_keeps_its_origin_whatever_a_value_holds() {
        let s = spec("name: n\ninputs:\n  - name: p\n    type: string\n    default: a\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: \"https://example.com/v/{{ params.p }}?q={{ params.p }}\"\n      timeout_s: 30\n");
        for v in [
            "@evil.test",
            "//evil.test",
            "\\\\evil.test",
            "#@evil.test",
            "x@y",
            "ok",
        ] {
            let r = req(|r| r.vars = Some(serde_json::json!({"p": v})));
            let p = plan(&s, &r, DbtDeploymentType::Staging, now()).unwrap();
            let url = p.steps[0].params.as_ref().unwrap()["url"].as_str().unwrap();
            let u = url::Url::parse(url).unwrap();
            assert_eq!(
                (u.host_str(), u.scheme()),
                (Some("example.com"), "https"),
                "{v}: {url}"
            );
        }
        // A file that writes its host as a template is refused with its own code, even if it
        // got past validation.
        let s = spec("name: n\ninputs:\n  - name: h\n    type: string\n    default: example.com\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: \"https://{{ params.h }}/x\"\n      timeout_s: 30\n");
        match plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now()) {
            Err(ApiError::Domain(DbtHttpError::Design { code, .. })) => {
                assert_eq!(code, "http_url_origin_templated")
            }
            other => panic!("expected a refusal, got {:?}", other.is_ok()),
        }
    }

    #[test]
    fn an_http_url_with_no_http_origin_is_refused_when_planned() {
        for url in ["ftp://example.com/x", "example.com/x", "\"\""] {
            let s = spec(&format!("name: n\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: {url}\n      timeout_s: 30\n"));
            match plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now()) {
                Err(ApiError::Domain(DbtHttpError::Design { code, .. })) => {
                    assert_eq!(code, "http_url_origin_templated", "{url}")
                }
                other => panic!("{url}: expected a refusal, got ok={}", other.is_ok()),
            }
        }
        // The scheme's case is the file's own.
        let s = spec("name: n\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: HTTPS://example.com/x\n      timeout_s: 30\n");
        assert!(plan(&s, &req(|_| {}), DbtDeploymentType::Staging, now()).is_ok());
    }

    const SQLQ: &str = "name: n\npartition:\n  kind: daily\n  timezone: Asia/Bangkok\n  start: 2026-01-01\ninputs:\n  - name: x\n    type: string\n    default: a1\n  - name: n\n    type: int\n    default: 7\nsteps:\n  - id: q\n    type: SQLTYPE\n    params:\n      connection: wh\n      catalog: hive\n      sql: \"SQLTEXT\"\n      timeout_s: 60\n      EXTRA\n";

    fn plan_sql(ty: &str, sql: &str, vars: serde_json::Value) -> DbtResult<Plan> {
        let extra = if ty == "wait.sql" {
            "interval_s: 30"
        } else {
            ""
        };
        let y = SQLQ
            .replace("SQLTYPE", ty)
            .replace("SQLTEXT", sql)
            .replace("EXTRA", extra);
        plan(
            &spec(&y),
            &req(|r| {
                r.partition = Some("2026-03-01".into());
                r.vars = Some(vars);
            }),
            DbtDeploymentType::Staging,
            now(),
        )
    }

    #[test]
    fn a_plan_shows_the_placeholders_and_the_typed_values_never_a_pasted_value() {
        for ty in ["sql.query", "wait.sql"] {
            let p = plan_sql(
                ty,
                "select {{ ds }}, {{ params.x }}, {{ params.n }}, {{ params.x }}",
                serde_json::json!({"x": "'; drop table t; --", "n": 5}),
            )
            .ok()
            .unwrap();
            let sp = p.steps[0].params.as_ref().unwrap();
            assert_eq!(sp["sql"], "select ?, ?, ?, ?", "{ty}");
            assert_eq!(
                sp["sql_binds"],
                serde_json::json!([
                    {"t": "date", "v": "2026-03-01"},
                    {"t": "text", "v": "'; drop table t; --"},
                    {"t": "int", "v": 5},
                    {"t": "text", "v": "'; drop table t; --"},
                ]),
                "{ty}: the same variable twice is two binds"
            );
            // The statement text and the command line never hold a value.
            assert!(!sp["sql"].as_str().unwrap().contains("drop"));
            assert!(!p.steps[0].command.contains("drop"));
        }
    }

    #[test]
    fn a_statement_without_a_template_has_no_binds() {
        let p = plan_sql("sql.query", "select 1", serde_json::json!({}))
            .ok()
            .unwrap();
        let sp = p.steps[0].params.as_ref().unwrap();
        assert_eq!(sp["sql"], "select 1");
        assert!(sp.get("sql_binds").is_none());
    }

    #[test]
    fn a_missing_value_and_a_template_in_the_wrong_place_are_param_invalid() {
        for sql in [
            "select {{ params.nope }}",
            "select '{{ ds }}'",
            "select {{ secret('K') }}",
            "select {{ ds }} where a = ?",
        ] {
            for ty in ["sql.query", "wait.sql"] {
                let c = code(plan_sql(ty, sql, serde_json::json!({})));
                assert!(
                    c.contains("param_invalid") || c.contains("ParamInvalid"),
                    "{ty} {sql}: {c}"
                );
            }
        }
    }

    #[test]
    fn a_value_that_spells_a_secret_call_is_bound_as_text() {
        // A statement never opens a secret; a value that looks like a call is only a value, and
        // goes to the engine as text apart from the statement.
        let p = plan_sql(
            "sql.query",
            "select {{ params.x }}",
            serde_json::json!({"x": "{{ secret('K') }}"}),
        )
        .ok()
        .unwrap();
        let sp = p.steps[0].params.as_ref().unwrap();
        assert_eq!(sp["sql"], "select ?");
        assert_eq!(
            sp["sql_binds"],
            serde_json::json!([{"t": "text", "v": "{{ secret('K') }}"}])
        );
    }

    #[test]
    fn a_variable_as_a_name_is_refused_and_vars_x_is_an_unknown_variable() {
        for sql in [
            "select * from {{ params.x }}",
            "select t.{{ params.x }} from t",
        ] {
            let c = code(plan_sql("sql.query", sql, serde_json::json!({})));
            assert!(c.contains("where a value goes"), "{sql}: {c}");
        }
        let c = code(plan_sql(
            "sql.query",
            "select {{ vars.x }}",
            serde_json::json!({}),
        ));
        assert!(c.contains("unknown variable `vars.x`"), "{c}");
    }
}
