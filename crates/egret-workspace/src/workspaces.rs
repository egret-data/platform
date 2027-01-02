//! Postgres-backed workspace CRUD.

use egret_core::{Error, Pagination, Result, UserId, WorkspaceId};
use egret_metastore::Db;
use uuid::Uuid;

use crate::model::{is_valid_slug, Workspace};

/// Why a workspace was not archived.
#[derive(Debug)]
pub enum ArchiveError {
    /// An Airflow instance of the workspace is not removed yet.
    AirflowInstanceExists,
    Other(Error),
}

#[derive(Clone)]
pub struct WorkspaceRepo {
    pub(crate) db: Db,
}

impl WorkspaceRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Insert a workspace row.
    ///
    /// Warehouse provisioning is **no longer done here** (CE-2 T4). The legacy
    /// A-2 path inserted a `catalogs` row in the same transaction; under the
    /// embedded-lakekeeper architecture the workspace's catalog is a lakekeeper
    /// *warehouse*, provisioned out-of-band by
    /// `egret_catalog_engine::provision_workspace_warehouse` from the
    /// server/handler layer (which holds the engine state + storage cfg +
    /// catalog store). Keeping that out of `WorkspaceRepo` avoids a circular
    /// crate dependency (egret-workspace must not depend on egret-catalog-engine)
    /// and keeps the warehouse round-trip (a live S3 `validate_access`) out of
    /// this DB transaction.
    pub async fn create(&self, slug: &str, name: &str, created_by: UserId) -> Result<Workspace> {
        if !is_valid_slug(slug) {
            return Err(Error::InvalidInput(format!("invalid slug: {slug}")));
        }

        let row = sqlx::query_as::<_, WorkspaceRow>(
            "INSERT INTO workspaces (slug, name, created_by) VALUES ($1, $2, $3) \
             RETURNING id, slug, name, status, created_at, created_by, NULL::text AS owner_name",
        )
        .bind(slug)
        .bind(name)
        .bind(created_by.0)
        .fetch_one(&self.db.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                Error::Conflict(format!("workspace slug already exists: {slug}"))
            }
            other => db_err(other),
        })?;

        Ok(row.into())
    }

    /// Return the workspace with `slug`, creating it when absent. Race-safe: when
    /// a concurrent caller creates it between the lookup and the insert, the
    /// unique violation ([`Error::Conflict`]) is absorbed and the winner's row
    /// is read back (KI-242, two simultaneous `egret init` runs).
    pub async fn get_or_create(
        &self,
        slug: &str,
        name: &str,
        created_by: UserId,
    ) -> Result<Workspace> {
        if let Some(ws) = self.get_by_slug(slug).await? {
            return Ok(ws);
        }
        match self.create(slug, name, created_by).await {
            Ok(ws) => Ok(ws),
            Err(Error::Conflict(_)) => self
                .get_by_slug(slug)
                .await?
                .ok_or_else(|| Error::Conflict(format!("workspace slug already exists: {slug}"))),
            Err(e) => Err(e),
        }
    }

    pub async fn list(&self, page: Pagination) -> Result<Vec<Workspace>> {
        let rows = sqlx::query_as::<_, WorkspaceRow>(
            "SELECT w.id, w.slug, w.name, w.status, w.created_at, w.created_by, \
                    NULLIF(u.name, '') AS owner_name \
             FROM workspaces w LEFT JOIN users u ON u.id = w.created_by \
             ORDER BY w.created_at DESC \
             LIMIT $1 OFFSET $2",
        )
        .bind(page.limit() as i64)
        .bind(page.offset() as i64)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    pub async fn get_by_slug(&self, slug: &str) -> Result<Option<Workspace>> {
        let row = sqlx::query_as::<_, WorkspaceRow>(
            "SELECT w.id, w.slug, w.name, w.status, w.created_at, w.created_by, \
                    NULLIF(u.name, '') AS owner_name \
             FROM workspaces w LEFT JOIN users u ON u.id = w.created_by \
             WHERE w.slug = $1",
        )
        .bind(slug)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(Into::into))
    }

    pub async fn get_by_id(&self, id: WorkspaceId) -> Result<Option<Workspace>> {
        let row = sqlx::query_as::<_, WorkspaceRow>(
            "SELECT w.id, w.slug, w.name, w.status, w.created_at, w.created_by, \
                    NULLIF(u.name, '') AS owner_name \
             FROM workspaces w LEFT JOIN users u ON u.id = w.created_by \
             WHERE w.id = $1",
        )
        .bind(id.0)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(Into::into))
    }

    pub async fn update_name(&self, id: WorkspaceId, name: &str) -> Result<()> {
        sqlx::query("UPDATE workspaces SET name = $1 WHERE id = $2")
            .bind(name)
            .bind(id.0)
            .execute(&self.db.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn archive(&self, id: WorkspaceId) -> std::result::Result<(), ArchiveError> {
        sqlx::query("UPDATE workspaces SET status = 'archived' WHERE id = $1")
            .bind(id.0)
            .execute(&self.db.pool)
            .await
            .map_err(|e| match &e {
                // The trigger of migration 0333.
                sqlx::Error::Database(d)
                    if d.constraint() == Some("workspaces_airflow_instance") =>
                {
                    ArchiveError::AirflowInstanceExists
                }
                _ => ArchiveError::Other(db_err(e)),
            })?;
        Ok(())
    }

    /// Set a workspace's lifecycle status (`active` | `archived`). Backs the
    /// control-plane restore (un-archive) route.
    pub async fn set_status(&self, id: WorkspaceId, status: &str) -> Result<()> {
        sqlx::query("UPDATE workspaces SET status = $1 WHERE id = $2")
            .bind(status)
            .bind(id.0)
            .execute(&self.db.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Reassign a workspace's owner (`created_by`). Backs the control-plane
    /// ownership-transfer route.
    pub async fn set_owner(&self, id: WorkspaceId, owner: UserId) -> Result<()> {
        sqlx::query("UPDATE workspaces SET created_by = $1 WHERE id = $2")
            .bind(owner.0)
            .bind(id.0)
            .execute(&self.db.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Count queries submitted in a workspace. Raw COUNT against the stable
    /// `query.queries` table (created in migration 0009, moved into the `query`
    /// schema in 0066); no Rust dependency on egret-query.
    pub async fn count_queries(&self, id: WorkspaceId) -> Result<i64> {
        let (n,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM query.queries WHERE workspace_id = $1")
                .bind(id.0)
                .fetch_one(&self.db.pool)
                .await
                .map_err(db_err)?;
        Ok(n)
    }

    /// Workspaces the principal can access: all active if `include_all` (platform_admin),
    /// else those where the user is a member directly or via a group (a live
    /// `allow` grant, `egret_auth::live_allow_grant!`, as `WsContext` admits).
    pub async fn list_for_principal(
        &self,
        user_id: UserId,
        include_all: bool,
    ) -> Result<Vec<Workspace>> {
        let rows = if include_all {
            sqlx::query_as::<_, WorkspaceRow>(
                "SELECT w.id, w.slug, w.name, w.status, w.created_at, w.created_by, \
                        NULLIF(u.name, '') AS owner_name \
                 FROM workspaces w LEFT JOIN users u ON u.id = w.created_by \
                 WHERE w.status = 'active' ORDER BY w.name",
            )
            .fetch_all(&self.db.pool)
            .await
        } else {
            sqlx::query_as::<_, WorkspaceRow>(concat!(
                "SELECT DISTINCT w.id, w.slug, w.name, w.status, w.created_at, w.created_by, \
                        NULLIF(u.name, '') AS owner_name \
                 FROM workspaces w \
                 JOIN access_grants ag ON ag.scope_id = w.id AND ag.scope_type = 'workspace' \
                 LEFT JOIN users u ON u.id = w.created_by \
                 WHERE w.status = 'active' \
                   AND ",
                egret_auth::live_allow_grant!("ag"),
                " \
                   AND ( (ag.principal_type = 'user'  AND ag.principal_id = $1) \
                      OR (ag.principal_type = 'group' AND ag.principal_id IN \
                             (SELECT group_id FROM user_groups WHERE user_id = $1)) ) \
                 ORDER BY w.name",
            ))
            .bind(user_id.0)
            .fetch_all(&self.db.pool)
            .await
        };
        Ok(rows.map_err(db_err)?.into_iter().map(Into::into).collect())
    }

    /// Active workspaces where the user (directly or via a group) holds a live
    /// `allow` object grant on at least one live data **app** of that workspace.
    /// This is the share-only entry of the switcher (KI-181): the caller may not be
    /// a member. Only `app` grants count; a share on a dashboard, chart, folder or
    /// any other object adds nothing. The caller drops the workspaces it already
    /// lists as a membership.
    pub async fn list_shared_app_workspaces(&self, user_id: UserId) -> Result<Vec<Workspace>> {
        let rows = sqlx::query_as::<_, WorkspaceRow>(concat!(
            "SELECT DISTINCT w.id, w.slug, w.name, w.status, w.created_at, w.created_by, \
                    NULLIF(u.name, '') AS owner_name \
             FROM workspaces w \
             JOIN analytics.apps a ON a.workspace_id = w.id AND a.deleted_at IS NULL \
             JOIN access_grants ag ON ag.scope_type = 'object' AND ag.object_type = 'app' \
                                  AND ag.scope_id = a.id \
             LEFT JOIN users u ON u.id = w.created_by \
             WHERE w.status = 'active' \
               AND ",
            egret_auth::live_allow_grant!("ag"),
            " \
               AND ( (ag.principal_type = 'user'  AND ag.principal_id = $1) \
                  OR (ag.principal_type = 'group' AND ag.principal_id IN \
                         (SELECT group_id FROM user_groups WHERE user_id = $1)) ) \
             ORDER BY w.name",
        ))
        .bind(user_id.0)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }
}

#[derive(sqlx::FromRow)]
struct WorkspaceRow {
    id: Uuid,
    slug: String,
    name: String,
    status: String,
    created_at: chrono::DateTime<chrono::Utc>,
    created_by: Option<Uuid>,
    owner_name: Option<String>,
}

impl From<WorkspaceRow> for Workspace {
    fn from(r: WorkspaceRow) -> Self {
        Workspace {
            id: WorkspaceId(r.id),
            slug: r.slug,
            name: r.name,
            status: r.status,
            created_at: r.created_at,
            created_by: r.created_by,
            owner_name: r.owner_name,
        }
    }
}

pub(crate) fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(anyhow::anyhow!(e))
}
