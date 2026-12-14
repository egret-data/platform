//! R1.5 PR 2: the findings about a pipeline file that need the workspace or the network, for the
//! step kinds that run. `pipeline_spec::check` is pure and cannot say these.
//!
//! - `host_not_allowed`: the literal host of an `http.request` URL is refused by the egress
//!   guard (not public, does not resolve). The guard runs again when the step runs, so this is
//!   an early answer, not the defence.
//! - `secret_not_permitted`: a header or body calls `secret()` and the author lacks
//!   `workflow:use_secrets`. The author is whoever validates or releases the file.

use egret_core::WorkspaceContext;
use egret_dbt_api::{issue_codes as code, DbtPipelineIssue, DbtPipelineSpec, DbtStepType};

use crate::pipeline_spec::step_issue;
use crate::routes::DbtState;

/// `workflow:use_secrets`, the permission that lets a flow call `secret()`.
pub const USE_SECRETS: &str = "workflow:use_secrets";

pub async fn kind_issues(
    st: &DbtState,
    ctx: &WorkspaceContext,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let mut out = Vec::new();
    let mut may_use_secrets: Option<bool> = None;
    for (i, s) in spec.steps.iter().enumerate() {
        if s.step_type != DbtStepType::HttpRequest {
            continue;
        }
        if let Some(url) = s
            .params
            .get("url")
            .and_then(|u| u.as_str())
            .filter(|u| !u.contains("{{"))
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
        let uses_secret = {
            let in_headers = s
                .params
                .get("headers")
                .and_then(|h| h.as_object())
                .is_some_and(|h| {
                    h.values()
                        .filter_map(|v| v.as_str())
                        .any(|v| !crate::step_http::secret_names(v).is_empty())
                });
            let in_body = s
                .params
                .get("body")
                .and_then(|b| b.as_str())
                .is_some_and(|b| !crate::step_http::secret_names(b).is_empty());
            in_headers || in_body
        };
        if uses_secret {
            let ok = match may_use_secrets {
                Some(ok) => ok,
                None => {
                    let ok = egret_core::authz::require(&*st.pdp, ctx, USE_SECRETS)
                        .await
                        .is_ok();
                    may_use_secrets = Some(ok);
                    ok
                }
            };
            if !ok {
                out.push(step_issue(
                    i,
                    s,
                    "params",
                    code::SECRET_NOT_PERMITTED,
                    format!("calling secret() needs {USE_SECRETS}"),
                ));
            }
        }
    }
    out
}
