//! Object-level share API (Effort B / B2-1a Task 4). Per-object grants let a
//! `<kind>:manage` holder share a single dashboard / chart / dataset / folder
//! with an outside user or group at a workspace role ("Viewer" = `ws_viewer`,
//! "Editor" = `ws_editor`). The grants are rows in `access_grants` with
//! `scope_type = 'object'`; the PDP (`grants_for` + `CedarPdp`) resolves them,
//! and a folder grant cascades to the items inside it.

use axum::extract::{Path, State};
use axum::routing::{delete, put};
use axum::{Json, Router};
use egret_core::authz::{require_object, ObjectRef};
use egret_core::{Error, WorkspaceContext, WorkspacePath};
use egret_metastore::Db;
use egret_workspace::context::WsContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::BiApiError;
use crate::routes::BiState;

/// The object kinds a share can target and their schema-qualified backing table.
/// Hard-coded so `kind` never reaches SQL as an interpolated identifier.
fn object_table(kind: &str) -> Option<&'static str> {
    match kind {
        "dashboard" => Some("analytics.dashboards"),
        "chart" => Some("analytics.charts"),
        "dataset" => Some("analytics.datasets"),
        "folder" => Some("analytics.folders"),
        "saved_query" => Some("analytics.saved_queries"),
        "app" => Some("analytics.apps"),
        "sheet" => Some("sheets.workbooks"),
        "workflow" => Some("workflow.flows"),
        "alert" => Some("automation.schedules"),
        _ => None,
    }
}

/// The action a caller must hold on an object of this kind to manage its shares
/// (and its tags), one literal arm per kind that HAS permissions of its own.
/// Every such kind uses `<kind>:manage`.
///
/// `folder` is deliberately not here: there is no `folder:*` permission. A folder
/// is gated on the kind of thing it holds -- see [`gate_kind`].
///
/// Literals rather than `format!("{kind}:manage")` so `catalog_drift` can see
/// each key as enforced (this is one of its `PERM_TABLE_FNS`). `None` for a kind
/// with no manage action.
fn manage_action(kind: &str) -> Option<&'static str> {
    match kind {
        "dashboard" => Some("dashboard:manage"),
        "chart" => Some("chart:manage"),
        "dataset" => Some("dataset:manage"),
        "saved_query" => Some("saved_query:manage"),
        "app" => Some("app:manage"),
        "sheet" => Some("sheet:manage"),
        "workflow" => Some("workflow:manage"),
        "alert" => Some("alert:manage"),
        _ => None,
    }
}

/// The action a caller must hold on an object of this kind to read it (and its
/// tags). Literal, for the reason [`manage_action`] is.
fn read_action(kind: &str) -> Option<&'static str> {
    match kind {
        "dashboard" => Some("dashboard:read"),
        "chart" => Some("chart:read"),
        "dataset" => Some("dataset:read"),
        "saved_query" => Some("saved_query:read"),
        "app" => Some("app:read"),
        "sheet" => Some("sheet:read"),
        "workflow" => Some("workflow:read"),
        "alert" => Some("alert:read"),
        _ => None,
    }
}

/// The action a caller must hold to export an object's data. Only sheets carry a
/// dedicated export permission today (`sheet:export`); the sheet export route
/// (`egret-sheets` `routes_export::start_export`) gates on it before anything else.
pub fn export_action(kind: &str) -> Option<&'static str> {
    match kind {
        "sheet" => Some("sheet:export"),
        _ => None,
    }
}

/// The kind whose permissions gate `(kind, id)`: the kind itself, or -- for a
/// folder -- the kind of thing the folder holds (`analytics.folders.entity_type`).
///
/// A share on a folder is a share on everything in it, so it asks for what
/// sharing one of those things asks for: a dashboards folder needs
/// `dashboard:manage`, an apps folder `app:manage`. The route used to ask for
/// `folder:manage`, a key no role holds and the catalog does not contain, and so
/// refused everyone -- workspace admins included.
///
/// `InvalidInput` for a folder of a kind that cannot be shared at all (Data API
/// endpoints): their folders only group, and an object grant on one
/// would be read by nothing.
/// Folder `entity_type` -> the kind that gates it. Workflow folders are stored
/// as `flow`; every other entity type is already the kind's own name.
fn folder_gate_kind(entity_type: &str) -> &str {
    match entity_type {
        "flow" => "workflow",
        other => other,
    }
}

async fn gate_kind(db: &Db, kind: &str, id: Uuid) -> Result<String, Error> {
    if kind != "folder" {
        return Ok(kind.to_string());
    }
    let held: String =
        sqlx::query_scalar("SELECT entity_type FROM analytics.folders WHERE id = $1")
            .bind(id)
            .fetch_optional(&db.pool)
            .await
            .map_err(|e| Error::Internal(e.into()))?
            .ok_or_else(|| Error::NotFound("folder".to_string()))?;
    let held = folder_gate_kind(&held).to_string();
    if manage_action(&held).is_none() {
        return Err(Error::InvalidInput(format!(
            "a folder of {held}s cannot be shared"
        )));
    }
    Ok(held)
}

/// [`read_action`] for a GATE kind (what [`gate_kind`] answers): the action a
/// reader must hold on an object of that kind. DG #4b route C asks the PDP
/// this per tagged object, so it cannot keep its own copy.
pub fn read_action_for_gate(gate: &str) -> Option<&'static str> {
    read_action(gate)
}

/// The kind whose permissions gate `(kind, id)` — see [`gate_kind`]. Public for
/// DG #4b route C.
pub async fn object_gate_kind(db: &Db, kind: &str, id: Uuid) -> Result<String, Error> {
    gate_kind(db, kind, id).await
}

/// The display name of `(kind, id)`, `None` when no such object exists.
/// `InvalidInput` for an unknown kind.
pub async fn object_name(db: &Db, kind: &str, id: Uuid) -> Result<Option<String>, Error> {
    let table = object_table(kind).ok_or_else(|| Error::InvalidInput(format!("kind: {kind}")))?;
    // Workflows have no `name`; their display name is `namespace.flow_id`.
    let sql = if kind == "workflow" {
        format!("SELECT namespace || '.' || flow_id FROM {table} WHERE id = $1")
    } else {
        format!("SELECT name FROM {table} WHERE id = $1")
    };
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(&db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))
}

/// [`manage_action`] for `(kind, id)`, through [`gate_kind`]. In practice an
/// unknown kind never reaches here -- `resolve` (via `object_ref`) rejects it
/// first as `InvalidInput` -- so the `NotFound` is only a backstop.
async fn manage_action_for(st: &BiState, kind: &str, id: Uuid) -> Result<&'static str, BiApiError> {
    let gate = gate_kind(&st.db, kind, id).await?;
    manage_action(&gate).ok_or_else(|| Error::NotFound("object kind".to_string()).into())
}

/// [`read_action`] for `(kind, id)`, through [`gate_kind`].
async fn read_action_for(st: &BiState, kind: &str, id: Uuid) -> Result<&'static str, BiApiError> {
    let gate = gate_kind(&st.db, kind, id).await?;
    read_action(&gate).ok_or_else(|| Error::NotFound("object kind".to_string()).into())
}

/// Resolve `(kind, id)` to the `ObjectRef` (folder + workspace ancestry) the PDP
/// needs. `NotFound` if the object is absent, `InvalidInput` for an unknown kind.
pub async fn object_ref(db: &Db, kind: &str, id: Uuid) -> Result<ObjectRef, Error> {
    let table = object_table(kind).ok_or_else(|| Error::InvalidInput(format!("kind: {kind}")))?;
    let sql = if kind == "folder" {
        "SELECT NULL::uuid AS folder_id, workspace_id FROM analytics.folders WHERE id = $1"
            .to_string()
    } else {
        format!("SELECT folder_id, workspace_id FROM {table} WHERE id = $1")
    };
    let row: Option<(Option<Uuid>, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(&db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    let (folder_id, workspace_id) = row.ok_or_else(|| Error::NotFound(kind.to_string()))?;
    Ok(ObjectRef {
        kind: kind.to_string(),
        id,
        folder_id,
        workspace_id: egret_core::WorkspaceId(workspace_id),
    })
}

// ── DTOs ─────────────────────────────────────────────────────────────────────

/// Body of a share grant: give `principal` a workspace `role` on this object.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ObjectGrantBody {
    /// `user` | `group`.
    pub principal_type: String,
    /// A user's email, a group's name, or a UUID.
    pub principal_id: String,
    /// `ws_viewer` (Viewer, read) | `ws_editor` (Editor, manage). For a "Blocked"
    /// grant, send `ws_editor` with `effect="deny"`.
    pub role: String,
    /// `allow` (default) | `deny`. A deny blocks the principal on this object.
    #[serde(default = "default_effect")]
    pub effect: String,
    /// Optional expiry (RFC3339). Omitted or `null` = never expires, which also
    /// clears the expiry of an existing grant; send the current value to keep it.
    /// Enforced at read time by the PDP/admission predicates, not here.
    #[serde(default)]
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn default_effect() -> String {
    "allow".to_string()
}

/// A single object-scoped grant on the object.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ObjectGrantDto {
    pub id: Uuid,
    pub principal_type: String,
    pub principal_id: Uuid,
    /// Human-readable grantee name: a user's email or a group's name. `None` if
    /// the principal row could not be resolved (e.g. deleted).
    pub principal_name: Option<String>,
    /// The workspace role name (`ws_viewer` | `ws_editor`).
    pub role: String,
    /// `allow` | `deny`.
    pub effect: String,
    /// Optional expiry (P2a). `None` = never expires. This is the object's own
    /// direct-grant list (manage-only), so an expired grant is still listed
    /// here — only the read-time admission predicates exclude expired grants.
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub fn shares_router() -> Router<BiState> {
    Router::new()
        .route(
            "/ws/{workspace}/objects/{kind}/{id}/grants",
            put(grant_put).get(grant_list),
        )
        .route(
            "/ws/{workspace}/objects/{kind}/{id}/grants/{grant_id}",
            delete(grant_delete),
        )
        .route(
            "/ws/{workspace}/objects/{kind}/{id}/tags",
            axum::routing::get(object_tags_list),
        )
        .route(
            "/ws/{workspace}/objects/{kind}/{id}/tags/{tag_id}",
            put(object_tag_assign).delete(object_tag_unassign),
        )
}

/// A classification tag carried by an object (Access P3.1). Local snake_case DTO
/// so egret-bi does not depend on egret-controlplane. `assignment_count` is the
/// tag's global assignment count (as computed by `TagRepo`).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct TagDto {
    pub id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub color: String,
    pub assignment_count: i64,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<crate::tags::Tag> for TagDto {
    fn from(t: crate::tags::Tag) -> Self {
        TagDto {
            id: t.id,
            key: t.key,
            name: t.name,
            description: t.description,
            color: t.color,
            assignment_count: t.assignment_count,
            created_at: t.created_at,
        }
    }
}

/// Validate the share role name and reject anything outside the sharable set.
fn valid_role(role: &str) -> Result<(), BiApiError> {
    match role {
        "ws_viewer" | "ws_editor" => Ok(()),
        _ => Err(Error::InvalidInput(format!("role: {role}")).into()),
    }
}

/// Validate the principal type.
fn valid_principal_type(pt: &str) -> Result<(), BiApiError> {
    match pt {
        "user" | "group" => Ok(()),
        _ => Err(Error::InvalidInput(format!("principal_type: {pt}")).into()),
    }
}

/// Validate the grant effect.
fn valid_effect(e: &str) -> Result<(), BiApiError> {
    match e {
        "allow" | "deny" => Ok(()),
        _ => Err(Error::InvalidInput(format!("effect: {e}")).into()),
    }
}

/// Resolve a principal identifier to its id: a real UUID passes through; else a
/// user is looked up by email and a group by name. `NotFound` if unknown.
async fn resolve_principal_id(db: &Db, ptype: &str, ident: &str) -> Result<Uuid, Error> {
    if let Ok(u) = Uuid::parse_str(ident) {
        return Ok(u);
    }
    let sql = match ptype {
        "user" => "SELECT id FROM users WHERE email = $1",
        "group" => "SELECT id FROM groups WHERE name = $1",
        _ => return Err(Error::InvalidInput(format!("bad principal_type: {ptype}"))),
    };
    sqlx::query_scalar(sql)
        .bind(ident)
        .fetch_optional(&db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))?
        .ok_or_else(|| Error::NotFound(format!("{ptype}: {ident}")))
}

/// A trashed object cannot GAIN access: `grant_put` and `object_tag_assign` answer 404, as
/// if the object were gone (restore it first). Revoking access is deliberately NOT
/// guarded -- `grant_list`, `grant_delete` and `object_tag_unassign` keep working on a
/// trashed object (for managers; a non-manager still gets 403), so a share that leaked
/// onto an object before it was trashed can be revoked without restoring it.
async fn require_not_trashed(
    st: &BiState,
    ctx: &WorkspaceContext,
    kind: &str,
    id: Uuid,
) -> Result<(), BiApiError> {
    if crate::trash::object_trashed(st, kind, id, ctx.workspace_id.0).await? {
        return Err(Error::NotFound(kind.to_string()).into());
    }
    Ok(())
}

/// Resolve `(kind, id)` to its `ObjectRef` and assert it lives in the path
/// workspace (else cross-tenant → `NotFound`). Shared by the share API and the
/// per-object BI handlers so both apply the same object + workspace guard before
/// `require_object`.
pub(crate) async fn resolve(
    st: &BiState,
    ctx: &WorkspaceContext,
    kind: &str,
    id: Uuid,
) -> Result<ObjectRef, BiApiError> {
    let obj = object_ref(&st.db, kind, id)
        .await
        .map_err(BiApiError::from)?;
    // The object must live in the workspace named on the path (else cross-tenant).
    if obj.workspace_id != ctx.workspace_id {
        return Err(Error::NotFound(kind.to_string()).into());
    }
    Ok(obj)
}

fn db_try<T>(r: Result<T, sqlx::Error>) -> Result<T, BiApiError> {
    r.map_err(|e| BiApiError::from(crate::BiError::Db(e)))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/objects/{kind}/{id}/grants",
    summary = "Grant access to an object",
    description = "Sets the principal's access on this object. An `allow` replaces any other `allow` role the principal has on it, so changing Editor to Viewer removes write access. The expiry is replaced too: a request without `expires_at` clears the stored one. A `deny` (Blocked) grant is separate: an `allow` never removes it, and it wins until it is deleted or expires.",
    tag = "shares",
    params(
        WorkspacePath,
        ("kind" = String, Path, description = "Object kind: dashboard | chart | dataset | folder | saved_query | app"),
        ("id" = Uuid, Path, description = "Object id"),
    ),
    request_body = ObjectGrantBody,
    responses(
        (status = 200, description = "Grant created, or the principal's existing grant replaced", body = ObjectGrantDto),
        (status = 400, description = "Unknown kind, role, or principal_type", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing <kind>:manage on the object", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such object in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn grant_put(
    State(st): State<BiState>,
    WsContext(ctx): WsContext,
    Path((_w, kind, id)): Path<(String, String, Uuid)>,
    Json(b): Json<ObjectGrantBody>,
) -> Result<Json<ObjectGrantDto>, BiApiError> {
    let obj = resolve(&st, &ctx, &kind, id).await?;
    require_object(
        &*st.pdp,
        &ctx,
        manage_action_for(&st, &kind, id).await?,
        obj,
    )
    .await
    .map_err(BiApiError::from)?;
    // After the permission check, never before: a caller without manage must get the same
    // 403 for a trashed object as for a live one (#1302).
    require_not_trashed(&st, &ctx, &kind, id).await?;
    valid_principal_type(&b.principal_type)?;
    valid_role(&b.role)?;
    valid_effect(&b.effect)?;

    let pid = resolve_principal_id(&st.db, &b.principal_type, &b.principal_id)
        .await
        .map_err(BiApiError::from)?;

    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = $1")
            .bind(&b.role)
            .fetch_optional(&st.db.pool)
            .await
            .map_err(|e| BiApiError::from(crate::BiError::Db(e)))?
            .ok_or_else(|| BiApiError::from(Error::InvalidInput(format!("role: {}", b.role))))?;

    // One allow role per principal and object: the PUT replaces whatever allow the
    // principal had. The lock makes two PUTs for the same pair take turns; without
    // it, a Viewer and an Editor PUT would not see each other's row and both stay.
    let mut tx = db_try(st.db.pool.begin().await)?;
    db_try(
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("object-grant:{id}:{}:{pid}", b.principal_type))
            .execute(&mut *tx)
            .await,
    )?;
    // The folder cannot be deleted between this and the insert, and one already
    // deleted takes no grant: a grant left on it would hold nothing.
    if kind == "folder" {
        let held: Option<Uuid> = db_try(
            sqlx::query_scalar("SELECT id FROM analytics.folders WHERE id = $1 FOR SHARE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await,
        )?;
        if held.is_none() {
            return Err(Error::NotFound(kind).into());
        }
    }
    // Allow rows only: a Blocked (deny) row is lifted by removing it, never by an allow.
    let mut removed_roles: Vec<String> = Vec::new();
    if b.effect == "allow" {
        removed_roles = db_try(
            sqlx::query_scalar(
                "DELETE FROM access_grants ag USING roles r \
                 WHERE r.id = ag.role_id \
                   AND ag.principal_type = $1 AND ag.principal_id = $2 AND ag.role_id <> $3 \
                   AND ag.scope_type = 'object' AND ag.scope_id = $4 AND ag.effect = 'allow' \
                 RETURNING r.name",
            )
            .bind(&b.principal_type)
            .bind(pid)
            .bind(role_id)
            .bind(id)
            .fetch_all(&mut *tx)
            .await,
        )?;
        removed_roles.sort();
    }
    let (grant_id, expires_at): (Uuid, Option<chrono::DateTime<chrono::Utc>>) = db_try(
        sqlx::query_as(
            "INSERT INTO access_grants \
               (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect, granted_by, expires_at) \
             VALUES ($1, $2, $3, 'object', $4, $5, $6, $7, $8) \
             ON CONFLICT ON CONSTRAINT access_grants_principal_role_scope_effect_key \
             DO UPDATE SET expires_at = EXCLUDED.expires_at, granted_by = EXCLUDED.granted_by \
             RETURNING id, expires_at",
        )
        .bind(&b.principal_type)
        .bind(pid)
        .bind(role_id)
        .bind(&kind)
        .bind(id)
        .bind(&b.effect)
        .bind(ctx.principal.user_id.0)
        .bind(b.expires_at)
        .fetch_one(&mut *tx)
        .await,
    )?;
    db_try(tx.commit().await)?;

    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "object_grant:put",
        "object",
        Some(format!("{kind}:{id}")),
        serde_json::json!({
            "principal_type": b.principal_type,
            "principal_id": b.principal_id,
            "role": b.role,
            "effect": b.effect,
            "expires_at": expires_at,
            "removed_roles": removed_roles,
        }),
    ));

    Ok(Json(ObjectGrantDto {
        id: grant_id,
        principal_type: b.principal_type,
        principal_id: pid,
        // The FE re-fetches the list (which resolves names) after a PUT, so we
        // don't resolve here.
        principal_name: None,
        role: b.role,
        effect: b.effect,
        expires_at,
    }))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/objects/{kind}/{id}/grants/{grant_id}",
    summary = "Revoke a grant on an object",
    tag = "shares",
    params(
        WorkspacePath,
        ("kind" = String, Path, description = "Object kind: dashboard | chart | dataset | folder | saved_query | app"),
        ("id" = Uuid, Path, description = "Object id"),
        ("grant_id" = Uuid, Path, description = "Grant id to revoke"),
    ),
    responses(
        (status = 200, description = "Grant revoked (idempotent)", body = egret_core::Ack),
        (status = 400, description = "Unknown kind", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing <kind>:manage on the object", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such object in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn grant_delete(
    State(st): State<BiState>,
    WsContext(ctx): WsContext,
    Path((_w, kind, id, grant_id)): Path<(String, String, Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, BiApiError> {
    let obj = resolve(&st, &ctx, &kind, id).await?;
    require_object(
        &*st.pdp,
        &ctx,
        manage_action_for(&st, &kind, id).await?,
        obj,
    )
    .await
    .map_err(BiApiError::from)?;
    // Scope the delete by the object so a manage holder can't revoke an unrelated grant.
    sqlx::query(
        "DELETE FROM access_grants \
         WHERE id = $1 AND scope_type = 'object' AND scope_id = $2",
    )
    .bind(grant_id)
    .bind(id)
    .execute(&st.db.pool)
    .await
    .map_err(|e| BiApiError::from(crate::BiError::Db(e)))?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "object_grant:delete",
        "object",
        Some(format!("{kind}:{id}")),
        serde_json::json!({ "grant_id": grant_id }),
    ));
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/objects/{kind}/{id}/grants",
    summary = "List grants on an object",
    tag = "shares",
    params(
        WorkspacePath,
        ("kind" = String, Path, description = "Object kind: dashboard | chart | dataset | folder | saved_query | app"),
        ("id" = Uuid, Path, description = "Object id"),
    ),
    responses(
        (status = 200, description = "Direct object grants", body = Vec<ObjectGrantDto>),
        (status = 400, description = "Unknown kind", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing <kind>:manage on the object", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such object in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn grant_list(
    State(st): State<BiState>,
    WsContext(ctx): WsContext,
    Path((_w, kind, id)): Path<(String, String, Uuid)>,
) -> Result<Json<Vec<ObjectGrantDto>>, BiApiError> {
    let obj = resolve(&st, &ctx, &kind, id).await?;
    // Listing the ACL exposes every grantee, so it is manage-only (matching
    // grant_put/grant_delete) — a merely read-shared recipient must not be able
    // to enumerate who else the object is shared with.
    require_object(
        &*st.pdp,
        &ctx,
        manage_action_for(&st, &kind, id).await?,
        obj,
    )
    .await
    .map_err(BiApiError::from)?;
    // LEFT JOIN resolves the grantee's display name: a user's email or a group's
    // name (following egret-auth `assignees_named`). `email` is `citext`, so cast
    // to `text` for a uniform `Option<String>` column.
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        Uuid,
        String,
        Uuid,
        Option<String>,
        String,
        String,
        Option<chrono::DateTime<chrono::Utc>>,
    )> = sqlx::query_as(
        "SELECT ag.id, ag.principal_type, ag.principal_id, \
                COALESCE(u.email::text, g.name) AS principal_name, \
                r.name AS role, ag.effect, ag.expires_at \
         FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
         LEFT JOIN users u ON ag.principal_type = 'user' AND u.id = ag.principal_id \
         LEFT JOIN groups g ON ag.principal_type = 'group' AND g.id = ag.principal_id \
         WHERE ag.scope_type = 'object' AND ag.scope_id = $1 \
         ORDER BY ag.created_at",
    )
    .bind(id)
    .fetch_all(&st.db.pool)
    .await
    .map_err(|e| BiApiError::from(crate::BiError::Db(e)))?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(gid, pt, pid, name, role, effect, expires_at)| ObjectGrantDto {
                    id: gid,
                    principal_type: pt,
                    principal_id: pid,
                    principal_name: name,
                    role,
                    effect,
                    expires_at,
                },
            )
            .collect(),
    ))
}

// ── Per-object classification tags (Access P3.1) ─────────────────────────────
// Reads gate on object READ (`require_object(read_action(kind))`), writes on
// object MANAGE (`require_object(manage_action(kind))`), same as the per-object
// BI handlers. Cross-workspace targets 404 via `resolve`. Metadata only — no
// authorization decision reads these assignments in this phase.

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/objects/{kind}/{id}/tags",
    summary = "List tags on an object",
    tag = "shares",
    params(
        WorkspacePath,
        ("kind" = String, Path, description = "Object kind: dashboard | chart | dataset | folder | saved_query | app"),
        ("id" = Uuid, Path, description = "Object id"),
    ),
    responses(
        (status = 200, description = "The object's classification tags", body = Vec<TagDto>),
        (status = 400, description = "Unknown kind", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing <kind>:read on the object", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such object in this workspace, or it is a trashed dataset, chart, dashboard, sheet, app, workflow or alert you cannot manage", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn object_tags_list(
    State(st): State<BiState>,
    WsContext(ctx): WsContext,
    Path((_w, kind, id)): Path<(String, String, Uuid)>,
) -> Result<Json<Vec<TagDto>>, BiApiError> {
    let obj = resolve(&st, &ctx, &kind, id).await?;
    require_object(
        &*st.pdp,
        &ctx,
        read_action_for(&st, &kind, id).await?,
        obj.clone(),
    )
    .await
    .map_err(BiApiError::from)?;
    // KI-394: a trashed object's tags are part of its detail — hidden from a reader who cannot
    // manage the object, like the detail read itself.
    let trashed = crate::trash::object_trashed(&st, &kind, id, ctx.workspace_id.0).await?;
    crate::trash::require_visible_when_trashed(
        &st,
        &ctx,
        &kind,
        manage_action_for(&st, &kind, id).await?,
        &obj,
        trashed,
    )
    .await?;
    let tags = crate::tags::TagRepo::new(st.db.clone())
        .tags_for_object(&kind, id)
        .await
        .map_err(BiApiError::from)?;
    Ok(Json(tags.into_iter().map(TagDto::from).collect()))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/objects/{kind}/{id}/tags/{tag_id}",
    summary = "Tag an object",
    tag = "shares",
    params(
        WorkspacePath,
        ("kind" = String, Path, description = "Object kind: dashboard | chart | dataset | folder | saved_query | app"),
        ("id" = Uuid, Path, description = "Object id"),
        ("tag_id" = Uuid, Path, description = "Tag id to assign"),
    ),
    responses(
        (status = 200, description = "Tag assigned (idempotent)", body = egret_core::Ack),
        (status = 400, description = "Unknown kind", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing <kind>:manage on the object", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such object in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn object_tag_assign(
    State(st): State<BiState>,
    WsContext(ctx): WsContext,
    Path((_w, kind, id, tag_id)): Path<(String, String, Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, BiApiError> {
    let obj = resolve(&st, &ctx, &kind, id).await?;
    require_object(
        &*st.pdp,
        &ctx,
        manage_action_for(&st, &kind, id).await?,
        obj,
    )
    .await
    .map_err(BiApiError::from)?;
    // After the permission check, never before: a caller without manage must get the same
    // 403 for a trashed object as for a live one (#1302).
    require_not_trashed(&st, &ctx, &kind, id).await?;
    crate::tags::TagRepo::new(st.db.clone())
        .assign(tag_id, &kind, id, Some(ctx.principal.user_id.0))
        .await
        .map_err(BiApiError::from)?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "tag:assign",
        "object",
        Some(format!("{kind}:{id}")),
        serde_json::json!({ "tag_id": tag_id }),
    ));
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/objects/{kind}/{id}/tags/{tag_id}",
    summary = "Remove a tag from an object",
    tag = "shares",
    params(
        WorkspacePath,
        ("kind" = String, Path, description = "Object kind: dashboard | chart | dataset | folder | saved_query | app"),
        ("id" = Uuid, Path, description = "Object id"),
        ("tag_id" = Uuid, Path, description = "Tag id to unassign"),
    ),
    responses(
        (status = 200, description = "Tag unassigned (idempotent)", body = egret_core::Ack),
        (status = 400, description = "Unknown kind", body = egret_core::http::ErrorBody),
        (status = 401, description = "Not authenticated", body = egret_core::http::ErrorBody),
        (status = 403, description = "Missing <kind>:manage on the object", body = egret_core::http::ErrorBody),
        (status = 404, description = "No such object in this workspace", body = egret_core::http::ErrorBody),
        (status = 500, description = "Internal error", body = egret_core::http::ErrorBody),
    ),
)]
async fn object_tag_unassign(
    State(st): State<BiState>,
    WsContext(ctx): WsContext,
    Path((_w, kind, id, tag_id)): Path<(String, String, Uuid, Uuid)>,
) -> Result<Json<serde_json::Value>, BiApiError> {
    let obj = resolve(&st, &ctx, &kind, id).await?;
    require_object(
        &*st.pdp,
        &ctx,
        manage_action_for(&st, &kind, id).await?,
        obj,
    )
    .await
    .map_err(BiApiError::from)?;
    crate::tags::TagRepo::new(st.db.clone())
        .unassign(tag_id, &kind, id)
        .await
        .map_err(BiApiError::from)?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "tag:unassign",
        "object",
        Some(format!("{kind}:{id}")),
        serde_json::json!({ "tag_id": tag_id }),
    ));
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// OpenAPI fragment for the object-share router.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        grant_put,
        grant_delete,
        grant_list,
        object_tags_list,
        object_tag_assign,
        object_tag_unassign,
    ),
    components(schemas(ObjectGrantBody, ObjectGrantDto, TagDto)),
    tags((name = "shares", description = "Per-object grants: share a dashboard / chart / dataset / folder / app / saved query / workflow / alert with a user or group at a workspace role")),
)]
pub struct BiSharesApi;

#[cfg(test)]
mod tests {
    use super::{export_action, folder_gate_kind, manage_action, object_table, read_action};

    /// Pins the action each kind requires, plus `app` from Data Apps P2. Every
    /// kind `object_table` accepts except `folder` has a manage action of its own,
    /// and nothing else does.
    /// `notebook` is pinned among the rejected kinds: Data Apps P6 retired
    /// notebook sharing, so it must resolve the same as any unknown kind.
    #[test]
    fn manage_action_per_kind_is_unchanged() {
        let expected = [
            ("dashboard", "dashboard:manage"),
            ("chart", "chart:manage"),
            ("dataset", "dataset:manage"),
            ("saved_query", "saved_query:manage"),
            ("app", "app:manage"),
            ("sheet", "sheet:manage"),
        ];
        for (kind, action) in expected {
            assert!(object_table(kind).is_some(), "{kind} must be a share kind");
            assert_eq!(manage_action(kind), Some(action), "{kind}");
        }
        // A folder is a share kind with no permission of its own: it borrows the
        // one of what it holds (`gate_kind`). `folder:manage` was never a real key.
        assert!(object_table("folder").is_some());
        assert_eq!(manage_action("folder"), None);
        assert_eq!(read_action("folder"), None);
        assert_eq!(object_table("workflow"), Some("workflow.flows"));
        assert_eq!(object_table("alert"), Some("automation.schedules"));
        assert_eq!(object_table("dashboard"), Some("analytics.dashboards"));
        assert_eq!(object_table("saved_query"), Some("analytics.saved_queries"));
        assert_eq!(object_table("sheet"), Some("sheets.workbooks"));
        assert_eq!(export_action("sheet"), Some("sheet:export"));
        assert_eq!(export_action("dashboard"), None);
        assert_eq!(manage_action("workflow"), Some("workflow:manage"));
        assert_eq!(read_action("workflow"), Some("workflow:read"));
        assert_eq!(manage_action("alert"), Some("alert:manage"));
        assert_eq!(read_action("alert"), Some("alert:read"));
        assert_eq!(folder_gate_kind("flow"), "workflow");
        assert_eq!(folder_gate_kind("alert"), "alert");
        assert_eq!(folder_gate_kind("dashboard"), "dashboard");
        for kind in [
            "dashboard",
            "chart",
            "dataset",
            "saved_query",
            "app",
            "sheet",
        ] {
            assert_eq!(read_action(kind), Some(format!("{kind}:read").as_str()));
        }
        for kind in ["", "data_api_endpoint", "apps", "Dashboard", "notebook"] {
            assert_eq!(object_table(kind), None, "{kind}");
            assert_eq!(manage_action(kind), None, "{kind}");
        }
    }
}
