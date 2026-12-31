//! The branches a pull request can be opened from (route 31), read from the git host.

use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::cr_api::open_host;
use crate::error::{DbtApiError, DbtResult};
use crate::githost::GitHostError;
use crate::planning::api::{pairs, value};
use crate::planning::errors::PlanError;
use crate::routes::DbtState;
use crate::{DBT_CR_CREATE, DBT_CR_READ};

/// Most names of one answer.
const MAX_BRANCHES: usize = 100;

/// Whether some branch name could start with `prefix`. Nothing else is put into a host path.
fn could_start_a_name(prefix: &str) -> bool {
    prefix.len() <= 255
        && !prefix.contains("..")
        && !prefix.contains("//")
        && !prefix.contains("@{")
        && !prefix.starts_with(['/', '-'])
        && !prefix.split('/').any(|part| part.starts_with('.'))
        && !prefix
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
}

/// The host's refusal in our words; its own text is logged, never sent.
pub(crate) fn refused(error: &GitHostError, not_allowed: &'static str) -> DbtApiError {
    let (status, code, message) = match error {
        GitHostError::Unauthorized | GitHostError::NotFound => (
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::GIT_HOST_UNAUTHORIZED,
            not_allowed,
        ),
        GitHostError::Blocked | GitHostError::Unreachable => (
            StatusCode::BAD_GATEWAY,
            codes::GIT_HOST_UNREACHABLE,
            "GitHub cannot be reached",
        ),
        GitHostError::Host(m) => {
            tracing::warn!("git host call failed: {m}");
            let message = if m.to_ascii_lowercase().contains("rate limit") || m.starts_with("429") {
                "GitHub's rate limit is reached, try again later"
            } else {
                "GitHub refused the request"
            };
            (StatusCode::BAD_GATEWAY, codes::GIT_HOST_ERROR, message)
        }
    };
    PlanError::Host {
        status,
        code,
        message,
    }
    .into()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/branches",
    summary = "List branches of the repository",
    description = "At most 100 branch names from the git host, the default branch first. `q` is a prefix, matched as written; without it at most 300 branches are read. Needs `dbt:cr:read` and `dbt:cr:create`. 60 requests a minute per person.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("q" = Option<String>, Query, description = "Start of the branch name"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtBranchList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 409, description = "`git_host_not_connected`", body = ErrorBody),
        (status = 422, description = "`git_host_unauthorized`", body = ErrorBody),
        (status = 429, description = "Too many requests", body = ErrorBody),
        (status = 502, description = "`git_host_error` or `git_host_unreachable`", body = ErrorBody),
    ),
)]
pub(crate) async fn list_branches(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtBranchList>> {
    need_to(&st, &ctx, DBT_CR_READ, "list branches").await?;
    need_to(&st, &ctx, DBT_CR_CREATE, "open pull requests").await?;
    let prefix = value(&pairs(raw), "q").unwrap_or_default();
    let ws = ctx.workspace_id.0;
    let (host, repo, project) = open_host(&st, ws, id).await?;
    if !could_start_a_name(&prefix) {
        return Ok(Json(DbtBranchList {
            items: Vec::new(),
            truncated: false,
        }));
    }
    if !st.planning.branch_lists.admit(ws, ctx.principal.user_id.0) {
        return Err(egret_core::Error::TooManyRequests.into());
    }
    let (mut items, more) = host
        .list_branches(&repo, &prefix)
        .await
        .map_err(|e| refused(&e, "GitHub says this project's token may not list branches"))?;
    let default = project.default_branch;
    if let Some(at) = items.iter().position(|n| *n == default) {
        items.remove(at);
        items.insert(0, default);
    } else if more && default.starts_with(&prefix) {
        // It lies past the pages that were read.
        items.insert(0, default);
    }
    let truncated = more || items.len() > MAX_BRANCHES;
    items.truncate(MAX_BRANCHES);
    Ok(Json(DbtBranchList { items, truncated }))
}

#[cfg(test)]
mod tests {
    use super::could_start_a_name;

    #[test]
    fn prefixes_of_a_branch_name() {
        for ok in ["", "a", "feat/", "v1.", "sửa-", "a@b", "it's", "7-fix"] {
            assert!(could_start_a_name(ok), "{ok:?}");
        }
        for bad in [
            "a b", "a..b", "a?b", "../x", "./x", "a/.b", "/a", "a//b", "-x", "a@{b", "a\nb", "a*",
        ] {
            assert!(!could_start_a_name(bad), "{bad:?}");
        }
    }
}
