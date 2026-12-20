//! KI-389: per-object **Blocked** (an explicit `deny` object grant) on every read path.
//!
//! Decisions still go through the PDP (`require_object`), the same helper the dataset and
//! dashboard detail routes use. Two things were missing:
//!
//! * **Lists.** `GET /datasets|charts|dashboards|sqllab/queries` checked only the
//!   workspace-level read permission, so a Blocked object stayed listed.
//!   [`retain_readable`] drops rows the PDP denies. One indexed query first finds the
//!   caller's object-scope deny rows; with none (the common case) it costs nothing more.
//! * **Data paths that reach a dataset through another object.** `charts/run`, `charts/data`
//!   and chart create/update take a dataset id: [`require_dataset_read`] is the strict
//!   per-object `dataset:read`. `charts/{id}/data` and dashboard cards are *transitive* (the
//!   chart or dashboard grant is the authority, so an object guest holds no dataset grant at
//!   all): [`require_dataset_not_blocked`] applies the strict check to workspace members and,
//!   for a guest, refuses only when an explicit deny row covers the dataset or its folder.
//!
//! Fail closed: any error while deciding is an error, never "visible".

use crate::error::BiApiError;
use crate::shares;
use crate::BiState;
use egret_core::authz::{AuthTarget, ObjectRef, Resource};
use egret_core::{Error, WorkspaceContext};
use std::collections::HashSet;
use uuid::Uuid;

const DS_READ: &str = "dataset:read";

/// Scope ids (objects and folders) on which the caller, directly or through a group, holds
/// an unexpired `deny` grant.
async fn deny_scopes(st: &BiState, ctx: &WorkspaceContext) -> Result<HashSet<Uuid>, BiApiError> {
    let groups: Vec<Uuid> = ctx.principal.group_ids.iter().map(|g| g.0).collect();
    deny_scopes_for(&st.db, ctx.principal.user_id.0, &groups)
        .await
        .map_err(BiApiError::from)
}

/// [`deny_scopes`] for a user who is not the caller (a schedule's owner).
async fn deny_scopes_for(
    db: &egret_metastore::Db,
    user: Uuid,
    groups: &[Uuid],
) -> Result<HashSet<Uuid>, Error> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT scope_id FROM access_grants \
         WHERE scope_type = 'object' AND effect = 'deny' AND scope_id IS NOT NULL \
           AND (expires_at IS NULL OR expires_at > now()) \
           AND ((principal_type = 'user' AND principal_id = $1) \
             OR (principal_type = 'group' AND principal_id = ANY($2)))",
    )
    .bind(user)
    .bind(groups)
    .fetch_all(&db.pool)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    Ok(ids.into_iter().collect())
}

/// Is `dataset_id` Blocked for `user` (not the caller: a schedule's owner, a render token's
/// owner)? Same decision as [`require_dataset_not_blocked`]: a workspace member is decided by
/// the PDP per object; a user who holds no workspace-level `dataset:read` (an object guest)
/// is refused only by an explicit deny on the dataset or its folder. Fail closed: a dataset
/// that is missing or lives in another workspace counts as blocked, and any error is an error.
pub async fn dataset_blocked_for_user(
    db: &egret_metastore::Db,
    pdp: &dyn egret_core::authz::Pdp,
    workspace_id: Uuid,
    user: Uuid,
    dataset_id: Uuid,
) -> Result<bool, Error> {
    let obj = match shares::object_ref(db, "dataset", dataset_id).await {
        Ok(o) if o.workspace_id.0 == workspace_id => o,
        Ok(_) | Err(Error::NotFound(_)) => return Ok(true),
        Err(e) => return Err(e),
    };
    let groups: Vec<Uuid> =
        sqlx::query_scalar("SELECT group_id FROM user_groups WHERE user_id = $1")
            .bind(user)
            .fetch_all(&db.pool)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
    let subject = egret_core::authz::Subject {
        user_id: egret_core::UserId(user),
        group_ids: groups
            .iter()
            .map(|g| egret_core::ids::GroupId(*g))
            .collect(),
        impersonator: None,
    };
    let ws_read = pdp
        .probe(
            &subject,
            DS_READ,
            &Resource::Workspace(egret_core::WorkspaceId(workspace_id)),
        )
        .await?
        .allow;
    if ws_read {
        let allowed = pdp
            .probe(&subject, DS_READ, &Resource::Object(obj))
            .await?
            .allow;
        return Ok(!allowed);
    }
    let scopes = deny_scopes_for(db, user, &groups).await?;
    Ok(covered(&scopes, obj.id, obj.folder_id))
}

fn covered(scopes: &HashSet<Uuid>, id: Uuid, folder: Option<Uuid>) -> bool {
    scopes.contains(&id) || folder.is_some_and(|f| scopes.contains(&f))
}

/// Keep only the rows the caller may `action` on. `key` yields `(id, folder_id)`.
pub(crate) async fn retain_readable<T>(
    st: &BiState,
    ctx: &WorkspaceContext,
    kind: &str,
    action: &str,
    rows: Vec<T>,
    key: impl Fn(&T) -> (Uuid, Option<Uuid>),
) -> Result<Vec<T>, BiApiError> {
    let scopes = deny_scopes(st, ctx).await?;
    if scopes.is_empty() {
        return Ok(rows);
    }
    let subject = ctx.principal.subject();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let (id, folder_id) = key(&row);
        if covered(&scopes, id, folder_id) {
            let obj = ObjectRef {
                kind: kind.to_string(),
                id,
                folder_id,
                workspace_id: ctx.workspace_id,
            };
            // `probe`: a list filter must not write one denied decision per hidden row.
            let allowed = st
                .pdp
                .probe(&subject, action, &Resource::Object(obj))
                .await
                .map_err(BiApiError::from)?
                .allow;
            if !allowed {
                continue;
            }
        }
        out.push(row);
    }
    Ok(out)
}

/// Strict per-object `dataset:read` (404 for a foreign or missing dataset, 403 when denied).
pub(crate) async fn require_dataset_read(
    st: &BiState,
    ctx: &WorkspaceContext,
    dataset_id: Uuid,
) -> Result<(), BiApiError> {
    let obj = shares::resolve(st, ctx, "dataset", dataset_id).await?;
    egret_core::authz::require_object(&*st.pdp, ctx, DS_READ, obj)
        .await
        .map_err(BiApiError::from)
}

/// For paths where a chart or dashboard grant is the authority: refuse when the dataset is
/// Blocked for the caller, without demanding a dataset grant from an object guest.
pub(crate) async fn require_dataset_not_blocked(
    st: &BiState,
    ctx: &WorkspaceContext,
    dataset_id: Uuid,
) -> Result<(), BiApiError> {
    let obj = shares::resolve(st, ctx, "dataset", dataset_id).await?;
    // A workspace member holds dataset:read at workspace level: the per-object decision
    // (deny, folder deny, role deny) is the PDP's.
    if egret_core::authz::require(&*st.pdp, ctx, DS_READ)
        .await
        .is_ok()
    {
        return egret_core::authz::require_object(&*st.pdp, ctx, DS_READ, obj)
            .await
            .map_err(BiApiError::from);
    }
    // An object guest: its chart/dashboard grant stays the authority, but an explicit deny
    // on the dataset (or its folder) still wins.
    let scopes = deny_scopes(st, ctx).await?;
    if covered(&scopes, obj.id, obj.folder_id) {
        return Err(Error::Forbidden.into());
    }
    Ok(())
}

/// KI-389 (S3): a chart whose dataset is Blocked for the caller stays listed (the chart
/// itself is not Blocked) but must not hand out the dataset's column names, which live in
/// `params.spec`. Decision: **redact, not deny**. A 403 on `GET /charts/{id}` would also stop
/// the caller from opening, moving or deleting a chart they own; with `params` emptied the
/// chart still shows by name and can be deleted, while any save is refused by
/// [`require_dataset_not_blocked`] on update. One cheap indexed query decides the common case
/// (no deny rows at all) before any per-dataset check.
pub(crate) async fn redact_blocked_chart_params(
    st: &BiState,
    ctx: &WorkspaceContext,
    charts: &mut [crate::model::ChartDto],
) -> Result<(), BiApiError> {
    let groups: Vec<Uuid> = ctx.principal.group_ids.iter().map(|g| g.0).collect();
    if deny_scopes_for(&st.db, ctx.principal.user_id.0, &groups)
        .await
        .map_err(BiApiError::from)?
        .is_empty()
    {
        return Ok(());
    }
    let mut verdict: std::collections::HashMap<Uuid, bool> = std::collections::HashMap::new();
    for c in charts.iter_mut() {
        let Ok(ds) = c.dataset_id.parse::<Uuid>() else {
            continue;
        };
        let blocked = match verdict.get(&ds) {
            Some(b) => *b,
            None => {
                let b = dataset_blocked_for_user(
                    &st.db,
                    &*st.pdp,
                    ctx.workspace_id.0,
                    ctx.principal.user_id.0,
                    ds,
                )
                .await
                .map_err(BiApiError::from)?;
                verdict.insert(ds, b);
                b
            }
        };
        if blocked {
            c.params = serde_json::json!({});
        }
    }
    Ok(())
}
