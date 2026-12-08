//! Persistence of the P4.2 tables (`dbt.git_hosts`, change requests, CI). Every query is scoped to
//! a project that belongs to the caller's workspace: the workspace id is part of the statement, so
//! a project id from another workspace finds nothing.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone)]
pub struct ChangeRepo {
    db: Db,
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

#[derive(Debug, Clone, FromRow)]
pub struct GitHostRow {
    pub project_id: Uuid,
    pub kind: String,
    pub api_base_url: Option<String>,
    pub token_secret_id: Uuid,
    pub webhook_secret_id: Option<Uuid>,
    pub webhook_secret_prev_id: Option<Uuid>,
    pub prev_expires_at: Option<DateTime<Utc>>,
    pub last_delivery_at: Option<DateTime<Utc>>,
    pub last_delivery_status: Option<String>,
    pub status_publish: String,
    pub token_ok: Option<bool>,
    pub token_scopes: Vec<String>,
    pub token_checked_at: Option<DateTime<Utc>>,
}

const COLS: &str = "h.project_id, h.kind, h.api_base_url, h.token_secret_id, h.webhook_secret_id, \
    h.webhook_secret_prev_id, h.prev_expires_at, h.last_delivery_at, h.last_delivery_status, \
    h.status_publish, h.token_ok, h.token_scopes, h.token_checked_at";

impl ChangeRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn git_host(&self, ws: Uuid, project: Uuid) -> Result<Option<GitHostRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLS} FROM dbt.git_hosts h JOIN dbt.projects p ON p.id = h.project_id \
             WHERE p.workspace_id = $1 AND h.project_id = $2"
        )))
        .bind(ws)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Stores the connection (the webhook secret ids survive a reconnect).
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_git_host(
        &self,
        ws: Uuid,
        project: Uuid,
        by: Uuid,
        api_base_url: Option<&str>,
        token_secret_id: Uuid,
        scopes: &[String],
    ) -> Result<GitHostRow> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO dbt.git_hosts AS h (project_id, kind, api_base_url, token_secret_id, \
                 token_ok, token_scopes, token_checked_at, created_by) \
             SELECT p.id, 'github', $3, $4, true, $5, now(), $6 \
               FROM dbt.projects p WHERE p.workspace_id = $1 AND p.id = $2 \
             ON CONFLICT (project_id) DO UPDATE SET api_base_url = EXCLUDED.api_base_url, \
                 token_secret_id = EXCLUDED.token_secret_id, token_ok = true, \
                 token_scopes = EXCLUDED.token_scopes, token_checked_at = now(), updated_at = now() \
             RETURNING {COLS}"
        )))
        .bind(ws)
        .bind(project)
        .bind(api_base_url)
        .bind(token_secret_id)
        .bind(scopes)
        .bind(by)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| Error::NotFound("dbt project".into()))
    }

    /// Removes the connection; open change requests stay and stop syncing. Returns the secret ids
    /// the connection held, so the caller can delete the webhook secrets.
    pub async fn delete_git_host(&self, ws: Uuid, project: Uuid) -> Result<Option<GitHostRow>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let row: Option<GitHostRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "DELETE FROM dbt.git_hosts h USING dbt.projects p \
             WHERE p.id = h.project_id AND p.workspace_id = $1 AND h.project_id = $2 \
             RETURNING {COLS}"
        )))
        .bind(ws)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        if row.is_some() {
            sqlx::query(
                "UPDATE dbt.change_requests SET sync_state = 'disconnected', updated_at = now() \
                 WHERE project_id = $1 AND status = 'open'",
            )
            .bind(project)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(row)
    }

    /// Makes `new` the current webhook secret; the one before stays valid for `overlap`.
    /// Returns the secret that fell out of the overlap window (to delete), if any.
    pub async fn rotate_webhook_secret(
        &self,
        ws: Uuid,
        project: Uuid,
        new: Uuid,
        overlap: chrono::Duration,
    ) -> Result<Option<Uuid>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let cur: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            "SELECT h.webhook_secret_id, h.webhook_secret_prev_id FROM dbt.git_hosts h \
             JOIN dbt.projects p ON p.id = h.project_id \
             WHERE p.workspace_id = $1 AND h.project_id = $2 FOR UPDATE OF h",
        )
        .bind(ws)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some((current, dropped)) = cur else {
            return Err(Error::NotFound("git host".into()));
        };
        sqlx::query(
            "UPDATE dbt.git_hosts SET webhook_secret_id = $2, webhook_secret_prev_id = $3, \
                 prev_expires_at = CASE WHEN $3::uuid IS NULL THEN NULL ELSE now() + $4 END, \
                 updated_at = now() WHERE project_id = $1",
        )
        .bind(project)
        .bind(new)
        .bind(current)
        .bind(overlap)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(dropped)
    }
}
