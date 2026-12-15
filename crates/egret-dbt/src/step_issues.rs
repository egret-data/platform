//! R1.5 PR 2: the findings about a pipeline file that need the workspace or the network, for the
//! step kinds that run. `pipeline_spec::check` is pure and cannot say these.
//!
//! - `host_not_allowed`: the literal host of an `http.request` / `wait.http` URL or a `notify`
//!   webhook URL is refused by the egress guard (not public, does not resolve). The guard runs
//!   again when the step runs, so this is an early answer, not the defence.
//! - `secret_not_permitted`: a header or body calls `secret()`, or a `notify` webhook names a
//!   signing secret, and the author lacks `workflow:use_secrets`. The author is whoever validates
//!   or releases the file.

use egret_core::WorkspaceContext;
use egret_dbt_api::{issue_codes as code, DbtPipelineIssue, DbtPipelineSpec, DbtStepType};

use crate::pipeline_spec::step_issue;
use crate::routes::DbtState;

/// `workflow:use_secrets`, the permission that lets a flow call `secret()`.
pub const USE_SECRETS: &str = "workflow:use_secrets";

async fn may_use_secrets(st: &DbtState, ctx: &WorkspaceContext, cached: &mut Option<bool>) -> bool {
    match *cached {
        Some(ok) => ok,
        None => {
            let ok = egret_core::authz::require(&*st.pdp, ctx, USE_SECRETS)
                .await
                .is_ok();
            *cached = Some(ok);
            ok
        }
    }
}

pub async fn kind_issues(
    st: &DbtState,
    ctx: &WorkspaceContext,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let mut out = Vec::new();
    let mut cached_secrets: Option<bool> = None;
    for (i, s) in spec.steps.iter().enumerate() {
        match s.step_type {
            DbtStepType::HttpRequest | DbtStepType::WaitHttp => {
                // A url with a template is vetted by its origin, which the file writes (a template
                // there is `http_url_origin_templated`, said by the pure check).
                if let Some(url) = s
                    .params
                    .get("url")
                    .and_then(|u| u.as_str())
                    .and_then(crate::pipeline_template::url_origin)
                    .filter(|o| !o.contains("{{"))
                {
                    if let Err(e) = egret_egress::vet(url, &st.egress_policy, &*st.resolver).await {
                        out.push(step_issue(
                            i,
                            s,
                            "params.url",
                            code::HOST_NOT_ALLOWED,
                            format!("the host is not allowed: {e}"),
                        ));
                    }
                }
                if crate::step_http::uses_secret(&s.params)
                    && !may_use_secrets(st, ctx, &mut cached_secrets).await
                {
                    out.push(step_issue(
                        i,
                        s,
                        "params",
                        code::SECRET_NOT_PERMITTED,
                        format!("calling secret() needs {USE_SECRETS}"),
                    ));
                }
            }
            DbtStepType::Notify
                if s.params.get("channel").and_then(|v| v.as_str()) == Some("webhook") =>
            {
                if let Some(url) = s
                    .params
                    .get("url")
                    .and_then(|u| u.as_str())
                    .filter(|u| crate::pipeline_notify::webhook_url_problem(u).is_none())
                {
                    if let Err(e) = egret_egress::vet(url, &st.egress_policy, &*st.resolver).await {
                        out.push(step_issue(
                            i,
                            s,
                            "params.url",
                            code::HOST_NOT_ALLOWED,
                            format!("the host is not allowed: {e}"),
                        ));
                    }
                }
                if s.params.get("secret").is_some_and(|v| !v.is_null())
                    && !may_use_secrets(st, ctx, &mut cached_secrets).await
                {
                    out.push(step_issue(
                        i,
                        s,
                        "params.secret",
                        code::SECRET_NOT_PERMITTED,
                        format!("calling secret() needs {USE_SECRETS}"),
                    ));
                }
            }
            _ => {}
        }
    }
    out
}

/// `engine_runtime_required` (a warning): the file has a step that runs on the Workflows engine
/// only, and no environment of the project has `engine_runtime` on, so a run would be refused
/// with 409. A warning, not an error: the switch is per environment and may be turned on later.
pub async fn runtime_issues(
    st: &DbtState,
    project: uuid::Uuid,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let engine: Vec<_> = spec
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.step_type.is_engine_kind())
        .collect();
    if engine.is_empty() {
        return Vec::new();
    }
    let any_on: Option<bool> = sqlx::query_scalar(
        "SELECT COALESCE(bool_or(engine_runtime), false) FROM dbt.environments WHERE project_id = $1",
    )
    .bind(project)
    .fetch_one(&st.jobs.repo.db().pool)
    .await
    .ok();
    // When the answer cannot be read, say nothing rather than guess.
    if any_on != Some(false) {
        return Vec::new();
    }
    engine
        .into_iter()
        .map(|(i, s)| {
            step_issue(
                i,
                s,
                "",
                code::ENGINE_RUNTIME_REQUIRED,
                format!(
                    "{} runs on the engine runtime, which no environment of this project has turned on",
                    s.step_type.as_str()
                ),
            )
        })
        .collect()
}
