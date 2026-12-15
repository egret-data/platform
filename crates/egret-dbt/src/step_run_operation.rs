//! `dbt.run_operation`: what `validate` and a release say about the author of the file. The
//! rules of the macro and its arguments are `crate::run_operation`; the list of macros is
//! `crate::pipeline_spec::check_allowlist`. Here only the permission: the author must hold
//! `pipeline:run_operation` (a run of a file saved by someone who held it needs nothing more).

use egret_core::WorkspaceContext;
use egret_dbt_api::{
    pipeline::issue_codes as code, DbtPipelineIssue, DbtPipelineSpec, DbtStepType,
};

use crate::pipeline_spec::step_issue;
use crate::routes::DbtState;
use crate::DBT_PIPELINE_RUN_OPERATION;

/// One `permission_denied` finding per `dbt.run_operation` step when the author lacks
/// `pipeline:run_operation`; nothing is asked when the file has no such step.
pub async fn permission_issues(
    st: &DbtState,
    ctx: &WorkspaceContext,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let steps: Vec<_> = spec
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.step_type == DbtStepType::DbtRunOperation)
        .collect();
    if steps.is_empty()
        || egret_core::authz::require(&*st.pdp, ctx, DBT_PIPELINE_RUN_OPERATION)
            .await
            .is_ok()
    {
        return Vec::new();
    }
    steps
        .into_iter()
        .map(|(i, s)| {
            step_issue(
                i,
                s,
                "type",
                code::PERMISSION_DENIED,
                format!("dbt.run_operation needs {DBT_PIPELINE_RUN_OPERATION}"),
            )
        })
        .collect()
}
