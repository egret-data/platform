//! The `/git-host` routes: connect a project to its pull-request host, show the connection and
//! rotate the webhook secret. The token is a workspace secret; it is read here only to probe the
//! host and is never stored, logged or returned.

use axum::http::StatusCode;
use chrono::Duration;
use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use rand::RngCore;
use uuid::Uuid;

use crate::change_store::GitHostRow;
use crate::error::{DbtHttpError, DbtResult};
use crate::git::GitCredential;
use crate::githost::{repo_slug, GitHostError};
use crate::projects::{check_repo_host, credential, require_bind};
use crate::routes::DbtState;

/// How long the secret before a rotation keeps signing valid deliveries.
pub const WEBHOOK_OVERLAP: Duration = Duration::minutes(10);

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, id: Uuid, detail: serde_json::Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_git_host",
        Some(id.to_string()),
        detail,
    ));
}

pub fn webhook_url(st: &DbtState, slug: &str, project: Uuid) -> String {
    format!(
        "{}/api/hooks/dbt/{slug}/{project}/github",
        st.public_url.trim_end_matches('/')
    )
}

async fn dto(
    st: &DbtState,
    slug: &str,
    repo: String,
    ws: Uuid,
    project: Uuid,
    r: GitHostRow,
) -> DbtResult<DbtGitHostDto> {
    let problem = match r.repo_mismatch_at {
        Some(_) => Some(st.changes.repository_changed(ws, project).await?),
        None => None,
    };
    Ok(DbtGitHostDto {
        kind: DbtGitHostKind::Github,
        api_base_url: r.api_base_url,
        repo,
        token_secret_id: r.token_secret_id,
        webhook: DbtGitHostWebhook {
            configured: r.webhook_secret_id.is_some(),
            url: webhook_url(st, slug, r.project_id),
            last_delivery_at: r.last_delivery_at,
            last_delivery_status: r.last_delivery_status,
        },
        problem: problem.map(str::to_string),
        status_publish: match r.status_publish.as_str() {
            "ok" => DbtStatusPublish::Ok,
            "failing" => DbtStatusPublish::Failing,
            _ => DbtStatusPublish::Unknown,
        },
        token_check: match (r.token_ok, r.token_checked_at) {
            (Some(ok), Some(checked_at)) => Some(DbtGitHostTokenCheck {
                ok,
                scopes: r.token_scopes,
                checked_at,
            }),
            _ => None,
        },
    })
}

pub async fn get(
    st: &DbtState,
    ctx: &WorkspaceContext,
    slug: &str,
    project: Uuid,
) -> DbtResult<DbtGitHostDto> {
    let ws = ctx.workspace_id.0;
    let p = st.projects.get(ws, project).await?;
    let row = st
        .changes
        .git_host(ws, project)
        .await?
        .ok_or_else(|| Error::NotFound("git host connection".into()))?;
    let repo = repo_slug(&p.repo_url).unwrap_or_default();
    dto(st, slug, repo, ws, project, row).await
}

pub async fn put(
    st: &DbtState,
    ctx: &WorkspaceContext,
    slug: &str,
    project: Uuid,
    req: DbtPutGitHostRequest,
) -> DbtResult<DbtGitHostDto> {
    // The token goes to a host the caller names: the same right as attaching a git credential.
    require_bind(st, ctx, DbtHttpError::GitHostChangeRequiresBind).await?;
    let ws = ctx.workspace_id.0;
    let p = st.projects.get(ws, project).await?;
    let repo = repo_slug(&p.repo_url).ok_or_else(|| {
        Error::InvalidInput("the project's repository URL has no owner/name".into())
    })?;
    let api = match req.api_base_url.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(u) => {
            let parsed = url::Url::parse(u).ok().filter(|x| {
                x.scheme() == "https" && x.host_str().is_some() && x.username().is_empty()
            });
            let Some(parsed) = parsed else {
                return Err(Error::InvalidInput(
                    "api_base_url must be an https URL without credentials".into(),
                )
                .into());
            };
            check_repo_host(st, parsed.as_str()).await?;
            Some(parsed.as_str().trim_end_matches('/').to_string())
        }
    };
    let token = match credential(st, ws, req.token_secret_id).await {
        Ok(Some(GitCredential::Basic { password, .. })) if !password.is_empty() => password,
        Ok(_) => {
            return Err(Error::InvalidInput(
                "token_secret_id must be a basic-auth secret whose password is the token".into(),
            )
            .into())
        }
        Err(_) => {
            return Err(Error::InvalidInput(
                "token_secret_id: no such basic-auth secret in this workspace".into(),
            )
            .into())
        }
    };
    let host = st.githosts.open(api.as_deref(), &token);
    let info = host.check(&repo).await.map_err(|e| match e {
        GitHostError::Unauthorized | GitHostError::NotFound => {
            ApiError::Domain(DbtHttpError::GitHostUnauthorized)
        }
        GitHostError::Blocked => ApiError::Domain(DbtHttpError::RepoHostBlocked),
        GitHostError::Unreachable => ApiError::Domain(DbtHttpError::GitHostUnreachable),
        GitHostError::Host(m) => {
            tracing::warn!(project = %project, "git host probe failed: {m}");
            ApiError::Domain(DbtHttpError::GitHostError)
        }
    })?;
    let by = ctx.principal.user_id.0;
    let row = st
        .changes
        .upsert_git_host(
            ws,
            project,
            by,
            api.as_deref(),
            req.token_secret_id,
            &info.scopes,
            &p.repo_url,
            info.repository_id,
        )
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ProjectRepositoryInUse))?;
    // A new connection can already answer for another repository than the project's.
    let row = match st.other_repository(ws, project, info.repository_id).await? {
        true => st.changes.git_host(ws, project).await?.unwrap_or(row),
        false => row,
    };
    audit(
        st,
        ctx,
        "dbt_git_host:connect",
        project,
        serde_json::json!({
            "repo": repo, "api_base_url": api,
            "token_secret_id": req.token_secret_id, "scopes": info.scopes,
        }),
    );
    dto(st, slug, repo, ws, project, row).await
}

pub async fn delete(st: &DbtState, ctx: &WorkspaceContext, project: Uuid) -> DbtResult<StatusCode> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let row = st
        .changes
        .delete_git_host(ws, project)
        .await?
        .ok_or_else(|| Error::NotFound("git host connection".into()))?;
    // The webhook secrets were minted for this connection alone.
    for id in [row.webhook_secret_id, row.webhook_secret_prev_id]
        .into_iter()
        .flatten()
    {
        let _ = st.secrets.delete(Some(ws), id).await;
    }
    audit(
        st,
        ctx,
        "dbt_git_host:disconnect",
        project,
        serde_json::json!({"token_secret_id": row.token_secret_id}),
    );
    Ok(StatusCode::NO_CONTENT)
}

pub async fn rotate_secret(
    st: &DbtState,
    ctx: &WorkspaceContext,
    slug: &str,
    project: Uuid,
) -> DbtResult<DbtWebhookSecretDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let row = st
        .changes
        .git_host(ws, project)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::GitHostNotConnected))?;
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let secret = hex::encode(raw);
    let name = format!(
        "dbt-webhook-{}-{}",
        &project.simple().to_string()[..8],
        chrono::Utc::now().timestamp_millis()
    );
    let id = st
        .secrets
        .create(
            Some(ws),
            &name,
            Some("dbt git host webhook secret (managed by dbt Studio)"),
            &secret,
        )
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    let dropped = match st
        .changes
        .rotate_webhook_secret(ws, project, id, WEBHOOK_OVERLAP)
        .await
    {
        Ok(d) => d,
        Err(e) => {
            let _ = st.secrets.delete(Some(ws), id).await;
            return Err(e.into());
        }
    };
    // The one that fell out of the overlap window is no longer valid anywhere.
    if let Some(old) = dropped {
        let _ = st.secrets.delete(Some(ws), old).await;
    }
    audit(
        st,
        ctx,
        "dbt_git_host:rotate_webhook_secret",
        project,
        serde_json::json!({"rotated": row.webhook_secret_id.is_some()}),
    );
    Ok(DbtWebhookSecretDto {
        webhook_url: webhook_url(st, slug, project),
        secret,
    })
}
