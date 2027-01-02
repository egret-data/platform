//! `dbt.projects` access. **Every statement carries `workspace_id`**: a project id from another
//! workspace is indistinguishable from a missing one (404), never a cross-workspace read.
//!
//! [`EngineInfo`] reads three other seams' tables (`query.databases`, `engine_mgmt.engines`,
//! `policy.authz_services`) with one read-only statement. That is deliberate: the answer to
//! "can this engine enforce a personal schema" is a join across them and has no owner-crate
//! API, and a wrong answer must fail closed (an unlinked engine is "unsupported").

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::{DbtEngineKind, DbtProjectDto};
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone)]
pub struct ProjectRepo {
    db: Db,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    name: String,
    repo_url: String,
    default_branch: String,
    subdirectory: String,
    dags_folder: String,
    try_environment_id: Option<Uuid>,
    git_secret_id: Option<Uuid>,
    engine_database_id: Uuid,
    dev_catalog: String,
    dbt_version: String,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    engine_kind: String,
    ranger_profile: bool,
}

macro_rules! cols {
    () => {
        "p.id, p.name, p.repo_url, p.default_branch, p.subdirectory, p.dags_folder, p.git_secret_id, \
         p.engine_database_id, p.dev_catalog, p.dbt_version, p.created_by, p.created_at, p.updated_at, \
         (SELECT m.environment_id FROM airflow.environment_instances m \
            JOIN dbt.environments en ON en.id = m.environment_id \
           WHERE m.project_id = p.id AND en.deployment_type <> 'production' LIMIT 1) \
             AS try_environment_id"
    };
}

macro_rules! ranger_expr {
    () => {
        "COALESCE((SELECT s.mechanism = 'ranger' FROM engine_mgmt.engines e \
          JOIN policy.authz_services s ON s.id = e.authz_service_id \
          WHERE e.id = d.engine_id), false)"
    };
}

macro_rules! ranger_col {
    () => {
        concat!(ranger_expr!(), " AS ranger_profile")
    };
}

impl TryFrom<Row> for DbtProjectDto {
    type Error = Error;

    fn try_from(r: Row) -> Result<Self> {
        let Some(engine_kind) = DbtEngineKind::from_engine_name(&r.engine_kind) else {
            tracing::warn!(
                project = %r.id,
                engine = %r.engine_kind,
                "unknown engine kind for dbt project"
            );
            return Err(Error::Internal(anyhow::anyhow!(
                "unknown engine kind for dbt project {}: {}",
                r.id,
                r.engine_kind
            )));
        };
        let capabilities = crate::projects::adapter_capabilities(
            engine_kind,
            personal_schema_supported(&r.engine_kind, r.ranger_profile),
        );
        Ok(DbtProjectDto {
            id: r.id,
            name: r.name,
            repo_url: r.repo_url,
            default_branch: r.default_branch,
            subdirectory: r.subdirectory,
            dags_folder: r.dags_folder,
            try_environment_id: r.try_environment_id,
            git_secret_id: r.git_secret_id,
            engine_database_id: r.engine_database_id,
            engine_kind,
            capabilities,
            dev_catalog: r.dev_catalog,
            dbt_version: r.dbt_version,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

/// Validated values to write. `None` on update means "leave unchanged".
pub struct NewProject {
    pub name: String,
    pub repo_url: String,
    pub default_branch: String,
    pub subdirectory: String,
    /// Not written by [`ProjectRepo::insert`]: a new project has the default.
    pub dags_folder: String,
    pub git_secret_id: Option<Uuid>,
    pub engine_database_id: Uuid,
    pub dev_catalog: String,
    pub dbt_version: String,
}

/// What the engine bound to a project can do, read from the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub database_id: Uuid,
    /// `trino` / `starrocks`.
    pub kind: String,
    pub host: String,
    pub port: i32,
    /// The connection is linked to a provisioned engine whose policy profile is Ranger-compiled
    /// (`mechanism = 'ranger'`). Only then can a `write, create, manage` grant on the personal
    /// schema be enforced; OPA, embedded-catalog and iceberg-rest profiles cannot.
    pub ranger_profile: bool,
}

impl EngineInfo {
    /// A session can only be started against a Trino engine under a Ranger profile.
    pub fn personal_schema_supported(&self) -> bool {
        personal_schema_supported(&self.kind, self.ranger_profile)
    }
}

/// The single rule behind `personal_schema` for both `EngineInfo` and a project DTO.
pub(crate) fn personal_schema_supported(kind: &str, ranger_profile: bool) -> bool {
    kind == "trino" && ranger_profile
}

fn conflict_or(e: sqlx::Error, what: &str) -> Error {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            Error::Conflict(format!("{what} already exists"))
        }
        _ => Error::Internal(e.into()),
    }
}

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

impl ProjectRepo {
    /// The pool, for the sibling repositories (environments and jobs) that share this seam.
    pub fn db(&self) -> Db {
        self.db.clone()
    }

    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn list(&self, ws: Uuid) -> Result<Vec<DbtProjectDto>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            ", d.engine AS engine_kind, ",
            ranger_col!(),
            " FROM dbt.projects p \
             JOIN query.databases d ON d.id = p.engine_database_id \
             WHERE p.workspace_id = $1 ORDER BY p.name"
        ))
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter_map(|r| match DbtProjectDto::try_from(r) {
                Ok(dto) => Some(dto),
                Err(e) => {
                    tracing::warn!(error = %e, "skipping a dbt project whose engine could not be read");
                    None
                }
            })
            .collect())
    }

    pub async fn get(&self, ws: Uuid, id: Uuid) -> Result<DbtProjectDto> {
        let row: Option<Row> = sqlx::query_as(concat!(
            "SELECT ",
            cols!(),
            ", d.engine AS engine_kind, ",
            ranger_col!(),
            " FROM dbt.projects p \
             JOIN query.databases d ON d.id = p.engine_database_id \
             WHERE p.workspace_id = $1 AND p.id = $2"
        ))
        .bind(ws)
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        row.map(DbtProjectDto::try_from)
            .transpose()?
            .ok_or_else(|| Error::NotFound("dbt project".into()))
    }

    pub async fn insert(&self, ws: Uuid, by: Uuid, p: &NewProject) -> Result<DbtProjectDto> {
        let row: Row = sqlx::query_as(concat!(
            "WITH inserted AS (INSERT INTO dbt.projects (workspace_id, name, repo_url, \
             default_branch, subdirectory, git_secret_id, engine_database_id, dev_catalog, \
             dbt_version, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING *) \
             SELECT ",
            cols!(),
            ", d.engine AS engine_kind, ",
            ranger_col!(),
            " FROM inserted p \
            JOIN query.databases d ON d.id = p.engine_database_id"
        ))
        .bind(ws)
        .bind(&p.name)
        .bind(&p.repo_url)
        .bind(&p.default_branch)
        .bind(&p.subdirectory)
        .bind(p.git_secret_id)
        .bind(p.engine_database_id)
        .bind(&p.dev_catalog)
        .bind(&p.dbt_version)
        .bind(by)
        .fetch_one(&self.db.pool)
        .await
        .map_err(|e| conflict_or(e, "a dbt project with this name"))?;
        DbtProjectDto::try_from(row)
    }

    /// Replace every mutable column with `p` (the handler merges the patch over the current row).
    pub async fn update(
        &self,
        tx: &mut sqlx::PgConnection,
        ws: Uuid,
        id: Uuid,
        p: &NewProject,
    ) -> Result<DbtProjectDto> {
        let row: Option<Row> = sqlx::query_as(concat!(
            "UPDATE dbt.projects p SET name=$3, repo_url=$4, default_branch=$5, subdirectory=$6, \
             git_secret_id=$7, engine_database_id=$8, dev_catalog=$9, dbt_version=$10, \
             dags_folder=$11, updated_at=now() FROM query.databases d \
             WHERE p.workspace_id=$1 AND p.id=$2 AND d.id=$8 RETURNING ",
            cols!(),
            ", d.engine AS engine_kind, ",
            ranger_col!()
        ))
        .bind(ws)
        .bind(id)
        .bind(&p.name)
        .bind(&p.repo_url)
        .bind(&p.default_branch)
        .bind(&p.subdirectory)
        .bind(p.git_secret_id)
        .bind(p.engine_database_id)
        .bind(&p.dev_catalog)
        .bind(&p.dbt_version)
        .bind(&p.dags_folder)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| conflict_or(e, "a dbt project with this name"))?;
        row.map(DbtProjectDto::try_from)
            .transpose()?
            .ok_or_else(|| Error::NotFound("dbt project".into()))
    }

    /// Deleting cascades to sessions and invocations. A live session blocks it (409): stop first.
    /// Whether an environment of the project uses an Airflow instance, which keeps the project.
    pub async fn airflow_mapped(&self, ws: Uuid, id: Uuid) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM airflow.environment_instances m \
             JOIN dbt.projects p ON p.id = m.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2)",
        )
        .bind(ws)
        .bind(id)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn delete(&self, ws: Uuid, id: Uuid) -> Result<()> {
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.sessions s JOIN dbt.projects p ON p.id = s.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2 \
             AND s.state IN ('starting','provisioning','ready','stopping'))",
        )
        .bind(ws)
        .bind(id)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        if live {
            return Err(Error::Conflict(
                "the project has running sessions; stop them first".into(),
            ));
        }
        let n = sqlx::query("DELETE FROM dbt.projects WHERE workspace_id = $1 AND id = $2")
            .bind(ws)
            .bind(id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?
            .rows_affected();
        if n == 0 {
            return Err(Error::NotFound("dbt project".into()));
        }
        Ok(())
    }

    /// The engine connection `database_id` of THIS workspace; `None` when it does not exist
    /// here (another workspace's connection is not visible).
    pub async fn engine_info(&self, ws: Uuid, database_id: Uuid) -> Result<Option<EngineInfo>> {
        let row: Option<(String, String, i32, bool)> = sqlx::query_as(concat!(
            "SELECT d.engine, d.host, d.port, ",
            ranger_expr!(),
            " FROM query.databases d WHERE d.workspace_id = $1 AND d.id = $2"
        ))
        .bind(ws)
        .bind(database_id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(row.map(|(kind, host, port, ranger_profile)| EngineInfo {
            database_id,
            kind,
            host,
            port,
            ranger_profile,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_engine_kind_is_an_internal_error_naming_the_engine() {
        let row = Row {
            id: Uuid::new_v4(),
            name: "p".into(),
            repo_url: "https://git.example.test/shop.git".into(),
            default_branch: "main".into(),
            subdirectory: String::new(),
            dags_folder: "dags".into(),
            git_secret_id: None,
            engine_database_id: Uuid::new_v4(),
            dev_catalog: "dbt_dev".into(),
            dbt_version: "1.10".into(),
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            engine_kind: "postgres".into(),
            ranger_profile: false,
            try_environment_id: None,
        };
        let err = DbtProjectDto::try_from(row).unwrap_err();
        assert!(matches!(err, Error::Internal(_)));
        assert!(err.to_string().contains("postgres"), "{err}");
    }
}
