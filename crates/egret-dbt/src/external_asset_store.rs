//! Storage of external assets (G2): the declarations of a project and the partitions published
//! for them. The publish upsert is the one write that two publishers can race on, so it is one
//! statement on the primary key of `dbt.asset_partitions`.

use chrono::{DateTime, Utc};
use egret_core::Result;
use egret_dbt_api::{DbtAssetPartitionDto, DbtExternalAssetDto};
use egret_metastore::Db;
use uuid::Uuid;

type PartitionRow = (String, DateTime<Utc>, Option<Uuid>, Option<Uuid>);

fn db_err(e: sqlx::Error) -> egret_core::Error {
    egret_core::Error::Internal(e.into())
}

/// Longest partition key a publish takes, in characters.
pub const PARTITION_KEY_MAX: usize = 200;
/// Longest description of an external asset, in characters.
pub const DESCRIPTION_MAX: usize = 500;

/// The shape the `external_assets_name_check` constraint enforces:
/// `^ext\.[a-z0-9_][a-z0-9_.]{0,126}$`. Kept in step with the migration; a name that passes here
/// and fails there would be a 500, and the tests try both.
pub fn name_is_valid(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("ext.") else {
        return false;
    };
    let b = rest.as_bytes();
    !b.is_empty()
        && b.len() <= 127
        && matches!(b[0], b'a'..=b'z' | b'0'..=b'9' | b'_')
        && b.iter()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.'))
}

/// A partition key a publish may carry: up to 200 characters, none a control character. `""` is
/// the partition of an asset that has none.
pub fn partition_key_is_valid(key: &str) -> bool {
    key.chars().count() <= PARTITION_KEY_MAX && !key.chars().any(char::is_control)
}

#[derive(Clone)]
pub struct ExternalAssetRepo {
    db: Db,
}

type AssetRow = (String, String, DateTime<Utc>, Option<DateTime<Utc>>);

fn dto((name, description, created_at, last_published_at): AssetRow) -> DbtExternalAssetDto {
    DbtExternalAssetDto {
        name,
        description,
        created_at,
        last_published_at,
    }
}

impl ExternalAssetRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn list(&self, project: Uuid) -> Result<Vec<DbtExternalAssetDto>> {
        let rows: Vec<AssetRow> = sqlx::query_as(
            "SELECT a.name, a.description, a.created_at, \
                    (SELECT max(p.published_at) FROM dbt.asset_partitions p \
                      WHERE p.project_id = a.project_id AND p.asset = a.name) \
               FROM dbt.external_assets a WHERE a.project_id = $1 ORDER BY a.name",
        )
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(dto).collect())
    }

    /// `None` when the project already has the name.
    pub async fn create(
        &self,
        project: Uuid,
        name: &str,
        description: &str,
        by: Uuid,
    ) -> Result<Option<DbtExternalAssetDto>> {
        let row: Option<AssetRow> = sqlx::query_as(
            "INSERT INTO dbt.external_assets (project_id, name, description, created_by) \
             VALUES ($1, $2, $3, $4) ON CONFLICT (project_id, name) DO NOTHING \
             RETURNING name, description, created_at, NULL::timestamptz",
        )
        .bind(project)
        .bind(name)
        .bind(description)
        .bind(by)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(dto))
    }

    pub async fn exists(&self, project: Uuid, name: &str) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.external_assets WHERE project_id = $1 AND name = $2)",
        )
        .bind(project)
        .bind(name)
        .fetch_one(&self.db.pool)
        .await
        .map_err(db_err)
    }

    /// The names of every external asset declared in the project, sorted.
    pub async fn names(&self, project: Uuid) -> Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT name FROM dbt.external_assets WHERE project_id = $1 ORDER BY name",
        )
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)
    }

    /// Removes the declaration and what was published for it in every environment of the project.
    /// `false` when it was not declared.
    pub async fn delete(&self, project: Uuid, name: &str) -> Result<bool> {
        let mut tx = self.db.pool.begin().await.map_err(db_err)?;
        let gone =
            sqlx::query("DELETE FROM dbt.external_assets WHERE project_id = $1 AND name = $2")
                .bind(project)
                .bind(name)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?
                .rows_affected()
                > 0;
        if gone {
            sqlx::query("DELETE FROM dbt.asset_partitions WHERE project_id = $1 AND asset = $2")
                .bind(project)
                .bind(name)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(gone)
    }

    /// Whether `env` belongs to `project`.
    pub async fn env_in_project(&self, project: Uuid, env: Uuid) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.environments WHERE id = $1 AND project_id = $2)",
        )
        .bind(env)
        .bind(project)
        .fetch_one(&self.db.pool)
        .await
        .map_err(db_err)
    }

    /// Record the partition. One statement on the primary key, so two publishers of the same
    /// partition end with one row and both succeed; a republish moves `published_at` and
    /// `published_by` and detaches the partition from any run (`run_id` NULL). The insert is
    /// conditional on the asset still being declared, so a publish racing a delete writes
    /// nothing and answers `None`.
    pub async fn publish(
        &self,
        env: Uuid,
        project: Uuid,
        asset: &str,
        key: &str,
        by: Uuid,
    ) -> Result<Option<DateTime<Utc>>> {
        sqlx::query_scalar(
            "INSERT INTO dbt.asset_partitions \
                 (environment_id, project_id, asset, partition_key, run_id, published_by) \
             SELECT $1, $2, $3, $4, NULL, $5 \
              WHERE EXISTS (SELECT 1 FROM dbt.external_assets a \
                             WHERE a.project_id = $2 AND a.name = $3) \
             ON CONFLICT (environment_id, asset, partition_key) \
               DO UPDATE SET published_at = now(), published_by = EXCLUDED.published_by, run_id = NULL \
             RETURNING published_at",
        )
        .bind(env)
        .bind(project)
        .bind(asset)
        .bind(key)
        .bind(by)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(db_err)
    }

    /// The partitions of `asset` the environment has, newest publication first.
    pub async fn history(
        &self,
        env: Uuid,
        project: Uuid,
        asset: &str,
        limit: i64,
    ) -> Result<Vec<DbtAssetPartitionDto>> {
        let rows: Vec<PartitionRow> = sqlx::query_as(
            "SELECT partition_key, published_at, published_by, run_id FROM dbt.asset_partitions \
              WHERE environment_id = $1 AND project_id = $2 AND asset = $3 \
              ORDER BY published_at DESC, partition_key DESC LIMIT $4",
        )
        .bind(env)
        .bind(project)
        .bind(asset)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .map(
                |(partition_key, published_at, published_by, run_id)| DbtAssetPartitionDto {
                    partition_key,
                    published_at,
                    published_by,
                    run_id,
                },
            )
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_constraint() {
        for ok in [
            "ext.a",
            "ext._",
            "ext.0.a.",
            &format!("ext.{}", "a".repeat(127)),
        ] {
            assert!(name_is_valid(ok), "{ok}");
        }
        for bad in [
            "ext.",
            "ext",
            "ext..a",
            "ext.A",
            "ext.a-b",
            "ext.é",
            "xext.a",
            "EXT.a",
            "marts.orders",
            &format!("ext.{}", "a".repeat(128)),
        ] {
            assert!(!name_is_valid(bad), "{bad}");
        }
    }

    #[test]
    fn partition_keys_are_bounded_and_printable() {
        assert!(partition_key_is_valid(""));
        assert!(partition_key_is_valid("2026-12-16"));
        assert!(partition_key_is_valid(&"é".repeat(200)));
        assert!(partition_key_is_valid("日本語/ключ 🚀"));
        assert!(!partition_key_is_valid(&"é".repeat(201)));
        assert!(!partition_key_is_valid("a\nb"));
        assert!(!partition_key_is_valid("a\u{0}b"));
        assert!(!partition_key_is_valid("a\u{7f}"));
    }
}
