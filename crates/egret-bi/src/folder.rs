//! Folder repository: per-type, flat folders. entity_type is 'chart'|'dashboard'|'dataset'.

use axum::http::StatusCode;
use egret_metastore::Db;
use uuid::Uuid;

use crate::error::BiError;

#[derive(Clone)]
pub struct FolderRepo {
    db: Db,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Folder {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub entity_type: String,
    pub name: String,
    pub created_by: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

const COLS: &str = "id, workspace_id, entity_type, name, created_by, created_at";

fn normalize_name(name: &str) -> Result<String, BiError> {
    crate::validation::validate_name("folder", "folder", name)
}

fn map_conflict_err(e: sqlx::Error) -> BiError {
    if let sqlx::Error::Database(ref dbe) = e {
        if dbe.is_unique_violation() {
            return BiError::coded(
                StatusCode::CONFLICT,
                "folder_name_taken",
                "a folder with that name already exists",
                serde_json::json!({}),
            );
        }
    }
    BiError::Db(e)
}

impl FolderRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn list(
        &self,
        workspace_id: Uuid,
        entity_type: &str,
    ) -> Result<Vec<Folder>, BiError> {
        let sql = format!(
            "SELECT {COLS} FROM analytics.folders WHERE workspace_id=$1 AND entity_type=$2 ORDER BY name"
        );
        Ok(sqlx::query_as::<_, Folder>(sqlx::AssertSqlSafe(sql))
            .bind(workspace_id)
            .bind(entity_type)
            .fetch_all(&self.db.pool)
            .await?)
    }

    /// Refuse a name that matches another folder in the same scope under
    /// Unicode NFC + case-folding (beyond the DB `lower(name)` index's reach).
    async fn ensure_unique(
        &self,
        workspace_id: Uuid,
        entity_type: &str,
        name: &str,
        exclude: Option<Uuid>,
    ) -> Result<(), BiError> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, name FROM analytics.folders WHERE workspace_id=$1 AND entity_type=$2",
        )
        .bind(workspace_id)
        .bind(entity_type)
        .fetch_all(&self.db.pool)
        .await?;
        let key = crate::validation::casefold_key(name);
        if rows
            .iter()
            .any(|(id, n)| Some(*id) != exclude && crate::validation::casefold_key(n) == key)
        {
            return Err(BiError::coded(
                StatusCode::CONFLICT,
                "folder_name_taken",
                "a folder with that name already exists",
                serde_json::json!({}),
            ));
        }
        Ok(())
    }

    pub async fn create(
        &self,
        workspace_id: Uuid,
        entity_type: &str,
        name: &str,
        created_by: Option<Uuid>,
    ) -> Result<Folder, BiError> {
        let name = normalize_name(name)?;
        self.ensure_unique(workspace_id, entity_type, &name, None)
            .await?;
        let sql = format!(
            "INSERT INTO analytics.folders (workspace_id, entity_type, name, created_by) \
             VALUES ($1,$2,$3,$4) RETURNING {COLS}"
        );
        sqlx::query_as::<_, Folder>(sqlx::AssertSqlSafe(sql))
            .bind(workspace_id)
            .bind(entity_type)
            .bind(name)
            .bind(created_by)
            .fetch_one(&self.db.pool)
            .await
            .map_err(map_conflict_err)
    }

    pub async fn rename(&self, id: Uuid, name: &str) -> Result<Option<Folder>, BiError> {
        let stored: Option<String> =
            sqlx::query_scalar("SELECT name FROM analytics.folders WHERE id=$1")
                .bind(id)
                .fetch_optional(&self.db.pool)
                .await?;
        let Some(stored) = stored else {
            return Ok(None);
        };
        let name = if name == stored {
            stored
        } else {
            let name = normalize_name(name)?;
            if let Some((workspace_id, entity_type)) = self.meta(id).await? {
                self.ensure_unique(workspace_id, &entity_type, &name, Some(id))
                    .await?;
            }
            name
        };
        let sql = format!("UPDATE analytics.folders SET name=$2 WHERE id=$1 RETURNING {COLS}");
        sqlx::query_as::<_, Folder>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(name)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(map_conflict_err)
    }

    /// Delete a folder, unless it carries an active Blocked (deny) grant: its objects
    /// would move out and the block would be lifted. The folder row stays locked from
    /// the check to the delete, so a Block being added at the same time is either seen
    /// here or finds no folder.
    pub async fn delete(&self, id: Uuid) -> Result<(), BiError> {
        let mut tx = self.db.pool.begin().await?;
        sqlx::query("SELECT 1 FROM analytics.folders WHERE id=$1 FOR UPDATE")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM access_grants \
                WHERE scope_type = 'object' AND object_type = 'folder' AND scope_id = $1 \
                  AND effect = 'deny' AND (expires_at IS NULL OR expires_at > now()) \
             )",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if blocked {
            return Err(BiError::coded(
                StatusCode::CONFLICT,
                "folder_has_blocks",
                "This folder has Blocked grants; remove them before deleting it.",
                serde_json::json!({}),
            ));
        }
        sqlx::query("DELETE FROM analytics.folders WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// (workspace_id, entity_type) of a folder, for the ownership/type guard. None if absent.
    pub async fn meta(&self, id: Uuid) -> Result<Option<(Uuid, String)>, BiError> {
        Ok(sqlx::query_as::<_, (Uuid, String)>(
            "SELECT workspace_id, entity_type FROM analytics.folders WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await?)
    }
}
