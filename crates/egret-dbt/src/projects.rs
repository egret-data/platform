//! Project CRUD and the connection test. Authorisation (`dbt:read` / `dbt:manage`) is done by
//! the route; this module owns validation, cross-checks (secret and engine belong to THIS
//! workspace, the engine can enforce a personal schema), persistence and audit.

use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use egret_secrets::secret_type::{BASIC_AUTH, SSH_AUTH};
use egret_secrets::SecretsError;
use std::time::Duration;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError, DbtResult, RenameUnchecked};
use crate::git::{self, GitCredential};
use crate::routes::DbtState;
use crate::store::{EngineInfo, NewProject};
use crate::validate;
use egret_core::http::ApiError;

/// Attaching a credential to a repository (or moving a credentialed repository to another host)
/// makes the server present that credential to the repository host. `dbt:manage` alone must not
/// turn any workspace secret into one the caller can point at a host they run, so it takes a bind
/// right: `secret:use` in this workspace, or (fallback for custom roles that already hold it) the
/// Platform `secret:read`. The bind right never reads a value.
const SECRET_USE: &str = "secret:use";
const SECRET_READ: &str = "secret:read";

/// The bind right: `secret:use` here, else the Platform `secret:read`. Only a refusal falls
/// through to the fallback; a failing policy engine is an error, not a second chance.
/// A refusal comes back as `refused` (a 403 with its own `code`), so a client need not compare
/// URLs to tell why.
pub(crate) async fn require_bind(
    st: &DbtState,
    ctx: &WorkspaceContext,
    refused: DbtHttpError,
) -> DbtResult<()> {
    let r = match egret_core::authz::require(&*st.pdp, ctx, SECRET_USE).await {
        Err(egret_core::Error::Forbidden) => {
            egret_core::authz::require(&*st.pdp, ctx, SECRET_READ).await
        }
        other => other,
    };
    match r {
        Err(egret_core::Error::Forbidden) => Err(ApiError::Domain(refused)),
        other => Ok(other?),
    }
}

/// Where a credential would be presented: host, port and transport. Anything that does not parse
/// counts as a different place, so a change to it needs the bind right.
///
/// The ssh user is not part of it: changing `git@h` to `other@h` on the same host and port needs
/// no bind right, because the secret still goes to that same host (the user name only picks the
/// account the host maps the key to).
fn same_remote(a: &str, b: &str) -> bool {
    match (git::remote_host(a), git::remote_host(b)) {
        (Some(x), Some(y)) => {
            x.host.eq_ignore_ascii_case(&y.host) && x.port == y.port && x.ssh == y.ssh
        }
        _ => false,
    }
}

/// A repository host: case-insensitive and without a trailing dot (a fully qualified spelling
/// of the same host).
fn normalise_host(raw: &str) -> String {
    let host = raw.trim_matches(['[', ']']).to_ascii_lowercase();
    host.strip_suffix('.').unwrap_or(&host).to_string()
}

/// Where a repository actually is: host (case-insensitive, no trailing dot), a non-default
/// port, and the path without a trailing slash or `.git` suffix. A different spelling of the
/// same repository compares equal; another repository does not.
fn repository_identity(raw: &str) -> Option<(String, Option<u16>, String)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (host, port, path) = if trimmed.starts_with("https://") || trimmed.starts_with("ssh://") {
        let ssh = trimmed.starts_with("ssh://");
        let u = url::Url::parse(trimmed).ok()?;
        let host = normalise_host(u.host_str()?);
        let default_port = if ssh { 22 } else { 443 };
        let port = u.port().filter(|p| *p != default_port);
        let path = u.path().trim_matches('/').to_string();
        (host, port, path)
    } else {
        let (left, path) = trimmed.split_once(':')?;
        let host = normalise_host(left.rsplit('@').next()?);
        (host, None, path.trim_matches('/').to_string())
    };
    let path = path.trim_end_matches('/');
    let path = if path.len() >= 4 && path[path.len() - 4..].eq_ignore_ascii_case(".git") {
        &path[..path.len() - 4]
    } else {
        path
    };
    let path = path.trim_end_matches('/').to_string();
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some((host, port, path))
}

/// GitHub owner and repository names are case-insensitive, so for a GitHub host the path
/// compares ignoring case; other hosts compare the path exactly.
fn same_repository(a: &str, b: &str, github: bool) -> bool {
    match (repository_identity(a), repository_identity(b)) {
        (Some(x), Some(y)) => {
            x.0 == y.0
                && x.1 == y.1
                && if github {
                    x.2.eq_ignore_ascii_case(&y.2)
                } else {
                    x.2 == y.2
                }
        }
        _ => false,
    }
}

/// Both URLs name the same web host and port.
fn same_web_host(a: &str, b: &str) -> bool {
    match (repository_identity(a), repository_identity(b)) {
        (Some(x), Some(y)) => x.0 == y.0 && x.1 == y.1,
        _ => false,
    }
}

/// Whether writing `next` points the project at another repository; refused when it has a
/// change request, unless `next_id`, the id the connection's host reports for `next`, is the one
/// the project holds: the same repository under a new name. A refusal names why that could not be
/// shown. The project row is locked first:
/// `apply_pr` holds it `FOR SHARE` while it writes a change request.
async fn check_move(
    tx: &mut sqlx::PgConnection,
    ws: Uuid,
    id: Uuid,
    next: &str,
    connected: bool,
    next_id: Result<Option<i64>, RenameUnchecked>,
) -> DbtResult<bool> {
    let internal = |e: sqlx::Error| DbtApiError::from(Error::Internal(e.into()));
    let held: Option<(String, Option<i64>)> = sqlx::query_as(
        "SELECT repo_url, host_repo_id FROM dbt.projects \
         WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(ws)
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    // A project that is gone answers 404 from the update itself.
    let Some((held, held_id)) = held.filter(|(held, _)| held != next) else {
        return Ok(false);
    };
    let used: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dbt.change_requests WHERE project_id = $1)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(internal)?;
    // Only a GitHub connection writes change requests, so their names ignore case.
    if same_repository(&held, next, used || connected) {
        return Ok(false);
    }
    if used {
        // Not a move: what the project knows about the repository still holds.
        let refused = |why| Err(ApiError::Domain(DbtHttpError::ProjectRenameUnchecked(why)));
        let other = Err(ApiError::Domain(DbtHttpError::ProjectRepositoryInUse));
        if !same_web_host(&held, next) {
            return other;
        }
        if !connected {
            return refused(RenameUnchecked::NotConnected);
        }
        if held_id.is_none() {
            return refused(RenameUnchecked::NotLearned);
        }
        return match next_id {
            Err(why) => refused(why),
            Ok(next_id) if next_id == held_id => {
                forget_mismatch(tx, id).await?;
                Ok(false)
            }
            Ok(_) => other,
        };
    }
    forget_mismatch(tx, id).await?;
    sqlx::query("UPDATE dbt.projects SET host_repo_id = NULL WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(ws)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    Ok(true)
}

/// The mark said the old address answered for another repository; the project has a new one.
async fn forget_mismatch(tx: &mut sqlx::PgConnection, id: Uuid) -> DbtResult<()> {
    sqlx::query("UPDATE dbt.git_hosts SET repo_mismatch_at = NULL WHERE project_id = $1")
        .bind(id)
        .execute(tx)
        .await
        .map_err(|e| DbtApiError::from(Error::Internal(e.into())))?;
    Ok(())
}

/// The repository host must not be internal address space (operator allow-list applies).
pub(crate) async fn check_repo_host(st: &DbtState, url: &str) -> DbtResult<()> {
    match git::vet_remote(url, &st.egress_policy, &*st.resolver).await {
        Err(git::VetError::Blocked) => Err(ApiError::Domain(DbtHttpError::RepoHostBlocked)),
        // A name that does not resolve yet is not an attack; the probe reports it.
        Ok(_) | Err(git::VetError::Unresolvable) => Ok(()),
    }
}

/// The branch must be on the remote (422 `default_branch_not_found`). A remote that cannot be
/// asked (down, no network, credential unreadable) does not block the save: the first session
/// reports it, and a repository that is briefly away must not stop an edit of another field.
async fn check_branch(
    st: &DbtState,
    ws: Uuid,
    url: &str,
    branch: &str,
    secret: Option<Uuid>,
) -> DbtResult<()> {
    let cred = match secret {
        Some(sid) => match credential(st, ws, sid).await {
            Ok(c) => c,
            Err(_) => return Ok(()),
        },
        None => None,
    };
    match st
        .branches
        .exists(url, branch, cred.as_ref(), &st.egress_policy, &*st.resolver)
        .await
    {
        Ok(false) => Err(ApiError::Domain(DbtHttpError::DefaultBranchNotFound)),
        Ok(true) => Ok(()),
        Err(e) => {
            tracing::warn!(error = %e, "default branch not checked: the remote could not be asked");
            Ok(())
        }
    }
}

/// The subdirectory must exist at the tip of the configured branch (422 `subdirectory_not_found`
/// naming both). A remote that cannot be asked (down, no network, credential unreadable) does not
/// block the save: the first session reports it.
async fn check_subdirectory(
    st: &DbtState,
    ws: Uuid,
    url: &str,
    branch: &str,
    subdirectory: &str,
    secret: Option<Uuid>,
) -> DbtResult<()> {
    if subdirectory.is_empty() {
        return Ok(());
    }
    let cred = match secret {
        Some(sid) => match credential(st, ws, sid).await {
            Ok(c) => c,
            Err(_) => return Ok(()),
        },
        None => None,
    };
    match st
        .subdirectories
        .exists(
            url,
            branch,
            subdirectory,
            cred.as_ref(),
            &st.egress_policy,
            &*st.resolver,
        )
        .await
    {
        Ok(false) => Err(ApiError::Domain(DbtHttpError::SubdirectoryNotFound {
            subdirectory: subdirectory.to_string(),
            branch: branch.to_string(),
        })),
        Ok(true) => Ok(()),
        Err(e) => {
            tracing::warn!(error = %e, "project subdirectory not checked: the remote could not be asked");
            Ok(())
        }
    }
}

const ENGINE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, id: Uuid, detail: serde_json::Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_project",
        Some(id.to_string()),
        detail,
    ));
}

/// One audit line per session a project change or delete took down: the user did not press
/// stop, so without it the session would just vanish from the trail.
fn audit_stopped(
    st: &DbtState,
    ctx: &WorkspaceContext,
    stopped: &[egret_dbt_api::DbtSessionDto],
    reason: &str,
    changed: &[&str],
) {
    for s in stopped {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ctx.workspace_id.0),
            "dbt_session:stop",
            "dbt_session",
            Some(s.id.to_string()),
            serde_json::json!({
                "project_id": s.project_id,
                "session_id": s.id,
                "state": s.state,
                "reason": reason,
                "changed": changed,
            }),
        ));
    }
}

/// The secret must be a git credential in this workspace (basic-auth PAT or ssh-auth key).
async fn check_secret(st: &DbtState, ws: Uuid, id: Uuid) -> Result<(), Error> {
    match st.secrets.get_meta(Some(ws), id).await {
        Ok(m) if m.r#type == BASIC_AUTH || m.r#type == SSH_AUTH => Ok(()),
        Ok(_) => Err(Error::InvalidInput(
            "git_secret_id must be a basic-auth (token) or ssh-auth (deploy key) secret".into(),
        )),
        Err(SecretsError::NotFound) => Err(Error::InvalidInput(
            "git_secret_id: no such secret in this workspace".into(),
        )),
        Err(e) => Err(Error::Internal(e.into())),
    }
}

/// Whether the dbt adapter for `kind` can be bound to a project: Trino and StarRocks. Mirrors
/// the binding gate in `check_engine`.
fn adapter_ready(kind: DbtEngineKind) -> bool {
    matches!(kind, DbtEngineKind::Trino | DbtEngineKind::StarRocks)
}

/// What the dbt adapter supports for `kind` and this connection profile. `data_diff` and
/// `preview` follow the same engine-support checks their callers use; `write_audit_publish` is
/// the dialect rule in `wap_adopt.rs` (only Trino) and the StarRocks refusal in `wap_deploy.rs`
/// / `release_store.rs` (`wap_unsupported_engine`); `personal_schema` is decided by the
/// connection profile (`EngineInfo::personal_schema_supported`).
pub(crate) fn adapter_capabilities(
    kind: DbtEngineKind,
    personal_schema_supported: bool,
) -> DbtAdapterCapabilities {
    let name = kind.as_str();
    let data_diff = crate::data_diff::Dialect::runnable(name).is_ok();
    let write_audit_publish = matches!(
        crate::data_diff::Dialect::runnable(name),
        Ok(crate::data_diff::Dialect::Trino)
    );
    let preview = crate::engine_sql::supported_engine(Some(name)).is_ok();
    DbtAdapterCapabilities {
        personal_schema: personal_schema_supported,
        write_audit_publish,
        data_diff,
        preview,
    }
}

/// The engine must exist in this workspace and be Trino or StarRocks.
///
/// A Trino connection must also be able to enforce a personal schema (Ranger profile), because
/// its Studio sessions and CI schemas rely on it. A StarRocks connection binds whatever its
/// profile: it serves CI, preview and data diff only. Studio sessions are refused for it at
/// `sessions_api::start` (`personal_schema_unsupported`) and WAP deploys are refused
/// (`wap_unsupported_engine`). Covered by
/// `engine_must_be_ranger_trino_or_starrocks_of_this_workspace` and
/// `the_engine_can_be_changed_between_trino_and_starrocks_but_not_to_another_engine`.
async fn check_engine(st: &DbtState, ws: Uuid, id: Uuid) -> DbtResult<EngineInfo> {
    let info = st.projects.engine_info(ws, id).await?.ok_or_else(|| {
        Error::InvalidInput("engine_database_id: no such connection in this workspace".into())
    })?;
    match info.kind.as_str() {
        "trino" => {
            if !info.personal_schema_supported() {
                return Err(ApiError::Domain(DbtHttpError::PersonalSchemaUnsupported));
            }
        }
        "starrocks" => {}
        other => {
            return Err(Error::InvalidInput(format!(
                "engine_database_id: dbt supports Trino and StarRocks, not {other}"
            ))
            .into());
        }
    }
    Ok(info)
}

pub async fn create(
    st: &DbtState,
    ctx: &WorkspaceContext,
    req: DbtCreateProjectRequest,
) -> DbtResult<DbtProjectDto> {
    let ws = ctx.workspace_id.0;
    let p = NewProject {
        name: validate::name(&req.name)?,
        repo_url: validate::repo_url(&req.repo_url)?,
        default_branch: match req.default_branch.as_deref() {
            Some(b) => validate::branch(b)?,
            None => validate::DEFAULT_BRANCH.to_string(),
        },
        subdirectory: validate::subdirectory(req.subdirectory.as_deref().unwrap_or(""))?,
        dags_folder: "dags".into(),
        git_secret_id: req.git_secret_id,
        engine_database_id: req.engine_database_id,
        dev_catalog: validate::dev_catalog(&req.dev_catalog)?,
        dbt_version: match req.dbt_version.as_deref() {
            Some(v) => validate::dbt_version(v, &st.supported_dbt_versions)?,
            None => validate::DEFAULT_DBT_VERSION.to_string(),
        },
    };
    check_repo_host(st, &p.repo_url).await?;
    if let Some(sid) = p.git_secret_id {
        require_bind(st, ctx, DbtHttpError::GitSecretBindForbidden).await?;
        check_secret(st, ws, sid).await?;
    }
    check_engine(st, ws, p.engine_database_id).await?;
    check_branch(st, ws, &p.repo_url, &p.default_branch, p.git_secret_id).await?;
    check_subdirectory(
        st,
        ws,
        &p.repo_url,
        &p.default_branch,
        &p.subdirectory,
        p.git_secret_id,
    )
    .await?;
    let created = st.projects.insert(ws, ctx.principal.user_id.0, &p).await?;
    audit(
        st,
        ctx,
        "dbt_project:create",
        created.id,
        serde_json::json!({
            "name": created.name,
            "repo_url": created.repo_url,
            "default_branch": created.default_branch,
            "git_secret_id": created.git_secret_id,
            "git_host": git::remote_host(&created.repo_url).map(|h| h.host),
            "engine_database_id": created.engine_database_id,
            "dev_catalog": created.dev_catalog,
        }),
    );
    Ok(created)
}

pub async fn update(
    st: &DbtState,
    ctx: &WorkspaceContext,
    id: Uuid,
    req: DbtUpdateProjectRequest,
) -> DbtResult<DbtProjectDto> {
    let ws = ctx.workspace_id.0;
    let cur = st.projects.get(ws, id).await?;
    if req.clear_git_secret == Some(true) && req.git_secret_id.is_some() {
        return Err(Error::InvalidInput(
            "send either git_secret_id or clear_git_secret, not both".into(),
        )
        .into());
    }
    let mut changed: Vec<&str> = Vec::new();
    let mut next = NewProject {
        name: cur.name.clone(),
        repo_url: cur.repo_url.clone(),
        default_branch: cur.default_branch.clone(),
        subdirectory: cur.subdirectory.clone(),
        dags_folder: cur.dags_folder.clone(),
        git_secret_id: cur.git_secret_id,
        engine_database_id: cur.engine_database_id,
        dev_catalog: cur.dev_catalog.clone(),
        dbt_version: cur.dbt_version.clone(),
    };
    if let Some(v) = &req.name {
        next.name = validate::name(v)?;
        changed.push("name");
    }
    if let Some(v) = &req.repo_url {
        next.repo_url = validate::repo_url(v)?;
        changed.push("repo_url");
    }
    if let Some(v) = &req.default_branch {
        next.default_branch = validate::branch(v)?;
        changed.push("default_branch");
    }
    if let Some(v) = &req.subdirectory {
        next.subdirectory = validate::subdirectory(v)?;
        changed.push("subdirectory");
    }
    if let Some(v) = &req.dags_folder {
        next.dags_folder = validate::dags_folder(v)?;
        changed.push("dags_folder");
    }
    if let Some(v) = &req.dev_catalog {
        next.dev_catalog = validate::dev_catalog(v)?;
        if next.dev_catalog != cur.dev_catalog {
            changed.push("dev_catalog");
        }
    }
    if let Some(v) = &req.dbt_version {
        next.dbt_version = validate::dbt_version(v, &st.supported_dbt_versions)?;
        changed.push("dbt_version");
    }
    if let Some(sid) = req.git_secret_id {
        if Some(sid) != cur.git_secret_id {
            require_bind(st, ctx, DbtHttpError::GitSecretBindForbidden).await?;
        }
        check_secret(st, ws, sid).await?;
        next.git_secret_id = Some(sid);
        changed.push("git_secret_id");
    } else if req.clear_git_secret == Some(true) {
        next.git_secret_id = None;
        changed.push("git_secret_id");
    }
    if let Some(eid) = req.engine_database_id {
        check_engine(st, ws, eid).await?;
        next.engine_database_id = eid;
        changed.push("engine_database_id");
    }
    if next.repo_url != cur.repo_url {
        check_repo_host(st, &next.repo_url).await?;
        // The attached credential would now be presented to a different host (or port, or over
        // another transport); a move inside the same remote, such as another path, is not a
        // re-bind. Judged on the final state, so it covers a PATCH that also sets the secret.
        if next.git_secret_id.is_some() && !same_remote(&cur.repo_url, &next.repo_url) {
            require_bind(st, ctx, DbtHttpError::GitHostChangeRequiresBind).await?;
        }
    }
    if next.repo_url != cur.repo_url
        || next.default_branch != cur.default_branch
        || next.git_secret_id != cur.git_secret_id
    {
        check_branch(
            st,
            ws,
            &next.repo_url,
            &next.default_branch,
            next.git_secret_id,
        )
        .await?;
    }
    if next.repo_url != cur.repo_url
        || next.default_branch != cur.default_branch
        || next.git_secret_id != cur.git_secret_id
        || next.subdirectory != cur.subdirectory
    {
        check_subdirectory(
            st,
            ws,
            &next.repo_url,
            &next.default_branch,
            &next.subdirectory,
            next.git_secret_id,
        )
        .await?;
    }
    // Moving to another engine or dev catalog leaves the developers' personal-schema grants on the
    // OLD engine/catalog; who loses them is read now, from the old target and the session rows,
    // before the update.
    let target_changed =
        next.engine_database_id != cur.engine_database_id || next.dev_catalog != cur.dev_catalog;
    let plan = match &st.studio {
        Some(m) if target_changed => m.plan_grant_revocation(&cur).await?,
        _ => Vec::new(),
    };
    let connected = next.repo_url != cur.repo_url && st.changes.git_host(ws, id).await?.is_some();
    // Asked before the transaction: what the host calls the new address, when it could be the
    // same repository renamed or transferred.
    let next_id = if connected
        && !same_repository(&cur.repo_url, &next.repo_url, true)
        && same_web_host(&cur.repo_url, &next.repo_url)
    {
        crate::cr_api::repository_id(st, ws, id, &next.repo_url).await
    } else {
        Ok(None)
    };
    let mut tx = st
        .projects
        .db()
        .pool
        .begin()
        .await
        .map_err(|e| DbtApiError::from(Error::Internal(e.into())))?;
    // Change requests are keyed by their number in the repository, so a project that has one
    // keeps its repository.
    let moves = check_move(&mut tx, ws, id, &next.repo_url, connected, next_id).await?;
    let updated = st.projects.update(&mut tx, ws, id, &next).await?;
    if moves {
        crate::planning::links::drop_project_branches(&mut tx, ws, id).await?;
    }
    tx.commit()
        .await
        .map_err(|e| DbtApiError::from(Error::Internal(e.into())))?;
    // A live session holds a clone of the OLD repo/branch/subdirectory (and was handed the
    // OLD credential); keeping it would show one thing and push another.
    let session_inputs = [
        "repo_url",
        "git_secret_id",
        "subdirectory",
        "default_branch",
        // The session's dbt profile and personal schema point at the old engine.
        "engine_database_id",
        "dev_catalog",
    ];
    if changed.iter().any(|c| session_inputs.contains(c)) {
        if let Some(m) = &st.studio {
            let stopped = m.stop_project(id).await?;
            let hit: Vec<&str> = changed
                .iter()
                .copied()
                .filter(|c| session_inputs.contains(c))
                .collect();
            audit_stopped(st, ctx, &stopped, "project_changed", &hit);
        }
    }
    // Sessions are stopped; take back the grants on the old engine. A failure is logged and
    // counted, never blocks the update; the next start on the new engine provisions afresh.
    let (revoked, failed) = match &st.studio {
        Some(m) if target_changed && !plan.is_empty() => m.revoke_grants(ws, &cur, &plan).await,
        _ => (0, 0),
    };
    let mut detail = serde_json::json!({ "name": updated.name, "changed": changed });
    // Who may present which credential to which host is what a reviewer asks later: record the
    // secret id (never a value) and the host it now points at.
    if changed.contains(&"git_secret_id") || changed.contains(&"repo_url") {
        detail["git_secret_id"] = serde_json::json!(updated.git_secret_id);
        detail["git_host"] = serde_json::json!(git::remote_host(&updated.repo_url).map(|h| h.host));
    }
    if target_changed {
        detail["grants_revoked"] = revoked.into();
        detail["grants_failed"] = failed.into();
    }
    audit(st, ctx, "dbt_project:update", id, detail);
    Ok(updated)
}

pub async fn delete(st: &DbtState, ctx: &WorkspaceContext, id: Uuid) -> DbtResult<()> {
    let ws = ctx.workspace_id.0;
    let cur = st.projects.get(ws, id).await?;
    // Before anything is stopped: a refused delete changes nothing.
    if st.projects.airflow_mapped(ws, id).await? {
        return Err(ApiError::Domain(DbtHttpError::AirflowEnvironmentMapped));
    }
    // Pods first: the cascade would drop the rows that say which pods exist.
    if let Some(m) = &st.studio {
        let stopped = m.stop_project(id).await?;
        audit_stopped(st, ctx, &stopped, "project_deleted", &[]);
    }
    // Which developers hold a personal-schema grant only because of this project; the delete
    // cascades the session rows that say so.
    let plan = match &st.studio {
        Some(m) => m.plan_grant_revocation(&cur).await?,
        None => Vec::new(),
    };
    if let Err(e) = st.projects.delete(ws, id).await {
        // Mapped since the check above: the foreign key of migration 0333 refused it.
        if st.projects.airflow_mapped(ws, id).await? {
            return Err(ApiError::Domain(DbtHttpError::AirflowEnvironmentMapped));
        }
        return Err(e.into());
    }
    // The row is gone; the working copies (uncommitted work of every user) go with it. A failure
    // here never blocks the delete: it is audited and the orphan reaper retries it.
    let vol = match &st.studio {
        Some(m) => m.delete_project_volumes(ws, id).await,
        None => Default::default(),
    };
    for f in &vol.failed {
        tracing::warn!(project = %id, failure = %f, "dbt: working copy not removed on project delete");
    }
    // Then the developers' personal-schema grants this project was the reason for.
    let (revoked, failed) = match &st.studio {
        Some(m) if !plan.is_empty() => m.revoke_grants(ws, &cur, &plan).await,
        _ => (0, 0),
    };
    audit(
        st,
        ctx,
        "dbt_project:delete",
        id,
        serde_json::json!({
            "name": cur.name, "repo_url": cur.repo_url,
            "volumes_removed": vol.removed, "volumes_failed": vol.failed.len(),
            "grants_revoked": revoked, "grants_failed": failed,
        }),
    );
    Ok(())
}

pub(crate) async fn credential(
    st: &DbtState,
    ws: Uuid,
    secret: Uuid,
) -> Result<Option<GitCredential>, String> {
    credential_from(&st.secrets, ws, secret).await
}

/// The workspace git credential of a project (#1018), from the workspace secret store alone (the
/// job pod's grant source has no `DbtState`).
pub(crate) async fn credential_from(
    secrets: &egret_secrets::WorkspaceSecretStore,
    ws: Uuid,
    secret: Uuid,
) -> Result<Option<GitCredential>, String> {
    let t = secrets
        .resolve_typed(Some(ws), secret)
        .await
        .map_err(|_| "the git credential secret cannot be read".to_string())?;
    if t.r#type == BASIC_AUTH {
        let (Some(u), Some(p)) = (t.data.get("username"), t.data.get("password")) else {
            return Err("the git credential secret is missing username/password".into());
        };
        Ok(Some(GitCredential::Basic {
            username: u.clone(),
            password: p.clone(),
        }))
    } else if t.r#type == SSH_AUTH {
        let Some(k) = t.data.get("ssh-privatekey") else {
            return Err("the git credential secret is missing ssh-privatekey".into());
        };
        Ok(Some(GitCredential::SshKey(k.clone())))
    } else {
        Err("the git credential secret has an unsupported type".into())
    }
}

async fn probe_engine(info: &Option<EngineInfo>) -> DbtProbeResult {
    let Some(i) = info else {
        return DbtProbeResult {
            ok: false,
            error: Some("the engine connection no longer exists".into()),
        };
    };
    let addr = format!("{}:{}", i.host, i.port);
    match tokio::time::timeout(ENGINE_PROBE_TIMEOUT, tokio::net::TcpStream::connect(&addr)).await {
        Ok(Ok(_)) => DbtProbeResult {
            ok: true,
            error: None,
        },
        Ok(Err(e)) => DbtProbeResult {
            ok: false,
            error: Some(format!("cannot reach {addr}: {e}")),
        },
        Err(_) => DbtProbeResult {
            ok: false,
            error: Some(format!(
                "{addr} timed out after {}s",
                ENGINE_PROBE_TIMEOUT.as_secs()
            )),
        },
    }
}

pub async fn test_connection(
    st: &DbtState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> DbtResult<DbtTestConnectionResponse> {
    let ws = ctx.workspace_id.0;
    let p = st.projects.get(ws, id).await?;

    let (git, remote_default_branch) = {
        let cred = match p.git_secret_id {
            Some(sid) => credential(st, ws, sid).await,
            None => Ok(None),
        };
        match cred {
            Err(e) => (
                DbtProbeResult {
                    ok: false,
                    error: Some(e),
                },
                None,
            ),
            Ok(c) => {
                match git::ls_remote(&p.repo_url, c.as_ref(), &st.egress_policy, &*st.resolver)
                    .await
                {
                    Ok(info) => (
                        DbtProbeResult {
                            ok: true,
                            error: None,
                        },
                        info.default_branch,
                    ),
                    Err(e) => (
                        DbtProbeResult {
                            ok: false,
                            error: Some(e),
                        },
                        None,
                    ),
                }
            }
        }
    };
    let info = st.projects.engine_info(ws, p.engine_database_id).await?;
    let engine = probe_engine(&info).await;
    let personal_schema_supported = info
        .as_ref()
        .is_some_and(EngineInfo::personal_schema_supported);
    let engine_kind = p.engine_kind;
    let capabilities = adapter_capabilities(engine_kind, personal_schema_supported);

    audit(
        st,
        ctx,
        "dbt_project:test_connection",
        id,
        serde_json::json!({
            "git_ok": git.ok,
            "engine_ok": engine.ok,
            "engine_kind": engine_kind,
        }),
    );
    Ok(DbtTestConnectionResponse {
        git,
        remote_default_branch,
        engine,
        engine_kind,
        adapter_ready: adapter_ready(engine_kind),
        capabilities,
        personal_schema_supported,
    })
}

#[allow(dead_code)]
fn _assert_error_types(_: DbtApiError) {}

const MAX_SECRET_NAME: usize = 128;

/// A workspace git credential: sealed on the way in, never read back. Needs the bind right on
/// top of `dbt:manage` (the route checks that), so one who may not aim a credential at a host
/// cannot mint one either. Errors never carry the value.
pub async fn create_git_secret(
    st: &DbtState,
    ctx: &WorkspaceContext,
    req: DbtCreateGitSecretRequest,
) -> DbtResult<DbtGitSecretDto> {
    require_bind(st, ctx, DbtHttpError::GitSecretBindForbidden).await?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > MAX_SECRET_NAME {
        return Err(Error::InvalidInput(format!("name: 1 to {MAX_SECRET_NAME} characters")).into());
    }
    if req.value.trim().is_empty() {
        return Err(Error::InvalidInput("value must not be empty".into()).into());
    }
    let (r#type, kind, data) = match req.kind.as_str() {
        "token" => {
            let user = req.username.as_deref().map(str::trim).unwrap_or_default();
            if user.is_empty() {
                return Err(Error::InvalidInput("username is required for a token".into()).into());
            }
            (
                BASIC_AUTH,
                "token",
                std::collections::BTreeMap::from([
                    ("username".to_string(), user.to_string()),
                    ("password".to_string(), req.value.clone()),
                ]),
            )
        }
        "deploy_key" => (
            SSH_AUTH,
            "deploy_key",
            std::collections::BTreeMap::from([("ssh-privatekey".to_string(), req.value.clone())]),
        ),
        _ => {
            return Err(Error::InvalidInput("kind must be token or deploy_key".into()).into());
        }
    };
    let id = match st
        .secrets
        .create_typed(Some(ctx.workspace_id.0), name, None, r#type, &data)
        .await
    {
        Ok(id) => id,
        Err(SecretsError::AlreadyExists(_)) => {
            return Err(ApiError::Domain(DbtHttpError::SecretNameTaken))
        }
        Err(e) => return Err(Error::Internal(e.into()).into()),
    };
    audit_secret(st, ctx, "dbt_git_secret:create", id, name, kind);
    Ok(DbtGitSecretDto {
        id,
        name: name.to_string(),
        kind: kind.to_string(),
    })
}

/// Delete a git credential of this workspace. Another workspace's, a system-managed or a
/// non-git secret answers 404, as if it did not exist; one still attached to a project is 409.
pub async fn delete_git_secret(st: &DbtState, ctx: &WorkspaceContext, id: Uuid) -> DbtResult<()> {
    require_bind(st, ctx, DbtHttpError::GitSecretBindForbidden).await?;
    let ws = ctx.workspace_id.0;
    let meta = match st.secrets.get_meta(Some(ws), id).await {
        Ok(m) if !m.system_managed && (m.r#type == BASIC_AUTH || m.r#type == SSH_AUTH) => m,
        Ok(_) | Err(SecretsError::NotFound) => return Err(Error::NotFound("secret".into()).into()),
        Err(e) => return Err(Error::Internal(e.into()).into()),
    };
    match st.secrets.delete(Some(ws), id).await {
        Ok(()) => {}
        Err(SecretsError::InUse(_)) => return Err(ApiError::Domain(DbtHttpError::SecretInUse)),
        Err(SecretsError::NotFound) => return Err(Error::NotFound("secret".into()).into()),
        Err(e) => return Err(Error::Internal(e.into()).into()),
    }
    let kind = if meta.r#type == BASIC_AUTH {
        "token"
    } else {
        "deploy_key"
    };
    audit_secret(st, ctx, "dbt_git_secret:delete", id, &meta.name, kind);
    Ok(())
}

fn audit_secret(
    st: &DbtState,
    ctx: &WorkspaceContext,
    action: &str,
    id: Uuid,
    name: &str,
    kind: &str,
) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_git_secret",
        Some(id.to_string()),
        serde_json::json!({ "name": name, "kind": kind }),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_flags_follow_the_engine_support_checks() {
        for kind in [DbtEngineKind::Trino, DbtEngineKind::StarRocks] {
            let caps = adapter_capabilities(kind, true);
            assert_eq!(
                caps.data_diff,
                crate::data_diff::Dialect::runnable(kind.as_str()).is_ok()
            );
            assert_eq!(
                caps.preview,
                crate::engine_sql::supported_engine(Some(kind.as_str())).is_ok()
            );
            assert_eq!(
                caps.write_audit_publish,
                matches!(
                    crate::data_diff::Dialect::runnable(kind.as_str()),
                    Ok(crate::data_diff::Dialect::Trino)
                )
            );
            assert!(adapter_ready(kind));
        }
        assert!(adapter_capabilities(DbtEngineKind::Trino, true).personal_schema);
        assert!(!adapter_capabilities(DbtEngineKind::Trino, false).personal_schema);
    }
}
