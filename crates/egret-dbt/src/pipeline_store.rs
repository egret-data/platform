//! P4.4 pipeline as code, stored: the copy of `pipelines/*.yml` a release carries
//! (`dbt.release_pipelines`) and the reads that serve it. Every query joins `dbt.projects` on
//! `workspace_id`, so a project or release of another workspace is a 404, never data.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::issue_codes as code;
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::Value;
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::git::PipelineFile;
use crate::pipeline_spec;

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(Error::Internal(e.into()))
}

fn not_found(what: &str) -> ApiError<DbtHttpError> {
    ApiError::from(Error::NotFound(what.into()))
}

/// A file of the release, read and checked, ready to insert.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub name: String,
    pub path: String,
    pub blob_sha: String,
    pub spec: Option<DbtPipelineSpec>,
    pub source_yaml: String,
    pub errors: Vec<DbtPipelineIssue>,
}

/// Reads and checks every file. A file that does not parse is kept with its finding (and no
/// spec): the release is still made, and the pipeline shows as `invalid` rather than vanishing.
pub fn prepare(files: &[PipelineFile]) -> Vec<Prepared> {
    prepare_with_external(files, &std::collections::BTreeSet::new())
}

/// [`prepare`] with the external assets declared in the project, so `ext.` leaves resolve.
pub fn prepare_with_external(
    files: &[PipelineFile],
    declared_external: &std::collections::BTreeSet<String>,
) -> Vec<Prepared> {
    files
        .iter()
        .filter_map(|f| {
            let name = f
                .path
                .strip_prefix("pipelines/")?
                .strip_suffix(".yml")?
                .to_string();
            let mut p = Prepared {
                name: name.clone(),
                path: f.path.clone(),
                blob_sha: f.blob_sha.clone(),
                spec: None,
                source_yaml: f.text.clone().unwrap_or_default(),
                errors: vec![],
            };
            match f.text.as_deref() {
                None => p.errors.push(DbtPipelineIssue {
                    path: String::new(),
                    step_id: None,
                    line: None,
                    column: None,
                    suggestion: None,
                    code: code::LIMIT_EXCEEDED.into(),
                    message: format!(
                        "the file is over {} KB",
                        pipeline_spec::MAX_YAML_BYTES / 1024
                    ),
                }),
                Some(text) => match pipeline_spec::parse_yaml(text) {
                    Err(issue) => p.errors.push(*issue),
                    Ok(parsed) => {
                        p.errors = pipeline_spec::check_with_external(
                            &parsed.spec,
                            Some(&name),
                            declared_external,
                        )
                        .errors;
                        p.spec = Some(parsed.spec);
                    }
                },
            }
            Some(p)
        })
        .collect()
}

/// Stamps the files into the release, in the transaction that creates it.
pub async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    release: Uuid,
    project: Uuid,
    files: &[Prepared],
) -> DbtResult<()> {
    for p in files {
        sqlx::query(
            "INSERT INTO dbt.release_pipelines \
             (release_id, project_id, name, path, blob_sha, spec, source_yaml, errors) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(release)
        .bind(project)
        .bind(&p.name)
        .bind(&p.path)
        .bind(&p.blob_sha)
        .bind(p.spec.as_ref().and_then(|s| serde_json::to_value(s).ok()))
        .bind(&p.source_yaml)
        .bind(serde_json::to_value(&p.errors).unwrap_or(Value::Array(vec![])))
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    }
    Ok(())
}

#[derive(FromRow)]
struct ReleaseRow {
    release_id: Uuid,
    #[sqlx(flatten)]
    row: Row,
}

#[derive(FromRow)]
struct Row {
    name: String,
    path: String,
    blob_sha: String,
    spec: Option<Value>,
    source_yaml: String,
    errors: Value,
    created_at: DateTime<Utc>,
}

/// One pipeline as the release stamped it.
#[derive(Debug, Clone)]
pub struct Stored {
    pub name: String,
    pub path: String,
    pub blob_sha: String,
    pub spec: Option<DbtPipelineSpec>,
    pub source_yaml: String,
    pub errors: Vec<DbtPipelineIssue>,
    pub created_at: DateTime<Utc>,
}

impl From<Row> for Stored {
    fn from(r: Row) -> Self {
        Stored {
            name: r.name,
            path: r.path,
            blob_sha: r.blob_sha,
            spec: r.spec.and_then(|v| serde_json::from_value(v).ok()),
            source_yaml: r.source_yaml,
            errors: serde_json::from_value(r.errors).unwrap_or_default(),
            created_at: r.created_at,
        }
    }
}

impl Stored {
    pub fn invalid(&self) -> bool {
        self.spec.is_none() || !self.errors.is_empty()
    }
}

/// The release a read is about, and the environment it was asked for.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub release_id: Uuid,
    pub number: i32,
    pub sha: String,
    /// `release:<n>`
    pub git_ref: String,
    pub env: Option<EnvPin>,
}

/// An environment of the project and the release it pins.
#[derive(Debug, Clone)]
pub struct EnvPin {
    pub env: DbtEnvRef,
    pub release_id: Option<Uuid>,
}

#[derive(Clone)]
pub struct PipelineRepo {
    db: Db,
}

impl PipelineRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// The environments of a project with the release each pins.
    pub async fn envs(&self, ws: Uuid, project: Uuid) -> DbtResult<Vec<EnvPin>> {
        let rows: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT e.id, e.name, e.deployment_type, e.release_id FROM dbt.environments e \
             JOIN dbt.projects p ON p.id = e.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2 ORDER BY e.name",
        )
        .bind(ws)
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, kind, release_id)| EnvPin {
                env: DbtEnvRef {
                    id,
                    name,
                    deployment_type: if kind == "production" {
                        DbtDeploymentType::Production
                    } else {
                        DbtDeploymentType::Staging
                    },
                },
                release_id,
            })
            .collect())
    }

    /// Picks the release: `release:<n>`, else the one `env` pins, else the newest. `None` when the
    /// project has no release yet. The project and the environment must be the workspace's.
    pub async fn resolve(
        &self,
        ws: Uuid,
        project: Uuid,
        git_ref: Option<&str>,
        env: Option<Uuid>,
    ) -> DbtResult<Option<Resolved>> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.projects WHERE id = $1 AND workspace_id = $2)",
        )
        .bind(project)
        .bind(ws)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        if !exists {
            return Err(not_found("dbt project"));
        }
        let pin = match env {
            None => None,
            Some(id) => Some(
                self.envs(ws, project)
                    .await?
                    .into_iter()
                    .find(|e| e.env.id == id)
                    .ok_or_else(|| not_found("dbt environment"))?,
            ),
        };
        let number = match git_ref {
            Some(r) => {
                let n = r
                    .strip_prefix("release:")
                    .ok_or_else(|| {
                        ApiError::from(Error::InvalidInput(
                            "ref is `release:<n>`; branches are not readable here yet".into(),
                        ))
                    })?
                    .parse::<i32>()
                    .map_err(|_| {
                        ApiError::from(Error::InvalidInput("ref is `release:<n>`".into()))
                    })?;
                Some(n)
            }
            None => None,
        };
        let pinned = if number.is_none() {
            pin.as_ref().and_then(|p| p.release_id)
        } else {
            None
        };
        let row: Option<(Uuid, i32, String)> = sqlx::query_as(
            "SELECT r.id, r.number, r.sha FROM dbt.releases r \
             JOIN dbt.projects p ON p.id = r.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2 \
               AND ($3::int IS NULL OR r.number = $3) AND ($4::uuid IS NULL OR r.id = $4) \
             ORDER BY r.number DESC LIMIT 1",
        )
        .bind(ws)
        .bind(project)
        .bind(number)
        .bind(pinned)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        if row.is_none() && number.is_some() {
            return Err(not_found("dbt release"));
        }
        Ok(row.map(|(release_id, number, sha)| Resolved {
            release_id,
            number,
            sha,
            git_ref: format!("release:{number}"),
            env: pin,
        }))
    }

    /// Every pipeline of a release, by name.
    pub async fn list(&self, release: Uuid) -> DbtResult<Vec<Stored>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT name, path, blob_sha, spec, source_yaml, errors, created_at \
             FROM dbt.release_pipelines WHERE release_id = $1 ORDER BY name",
        )
        .bind(release)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Stored::from).collect())
    }

    /// Every pipeline of several releases in one query, by release, each list by name.
    pub async fn list_many(&self, releases: &[Uuid]) -> DbtResult<HashMap<Uuid, Vec<Stored>>> {
        let rows: Vec<ReleaseRow> = sqlx::query_as(
            "SELECT release_id, name, path, blob_sha, spec, source_yaml, errors, created_at \
             FROM dbt.release_pipelines WHERE release_id = ANY($1) ORDER BY release_id, name",
        )
        .bind(releases)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut out: HashMap<Uuid, Vec<Stored>> = HashMap::new();
        for r in rows {
            out.entry(r.release_id).or_default().push(r.row.into());
        }
        Ok(out)
    }

    pub async fn get(&self, release: Uuid, name: &str) -> DbtResult<Option<Stored>> {
        let row: Option<Row> = sqlx::query_as(
            "SELECT name, path, blob_sha, spec, source_yaml, errors, created_at \
             FROM dbt.release_pipelines WHERE release_id = $1 AND name = $2",
        )
        .bind(release)
        .bind(name)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(row.map(Stored::from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: Option<&str>) -> PipelineFile {
        PipelineFile {
            path: format!("pipelines/{name}.yml"),
            blob_sha: "a".repeat(40),
            text: text.map(String::from),
        }
    }

    const OK: &str = "name: daily\nsteps:\n  - id: a\n    type: dbt.build\n";

    #[test]
    fn prepare_keeps_broken_files_as_invalid_pipelines() {
        let p = prepare(&[
            file("daily", Some(OK)),
            file("broken", Some("name: [")),
            file("renamed", Some(OK)),
            file("big", None),
        ]);
        assert_eq!(p.len(), 4);
        assert!(p[0].errors.is_empty() && p[0].spec.is_some());
        assert_eq!(p[1].errors[0].code, code::YAML_SYNTAX);
        assert!(p[1].spec.is_none());
        // The spec parsed but its name is not the file's: kept, with the finding.
        assert_eq!(p[2].errors[0].code, code::NAME_MISMATCH);
        assert!(p[2].spec.is_some());
        assert_eq!(p[3].errors[0].code, code::LIMIT_EXCEEDED);
        assert_eq!(p[3].source_yaml, "");
    }

    #[test]
    fn prepare_resolves_ext_leaves_against_declared_external_assets() {
        let text = "name: daily\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      timeout_s: 60\n      condition:\n        all:\n          - asset: ext.a\n";
        let undeclared = prepare(&[file("daily", Some(text))]);
        assert_eq!(undeclared[0].errors[0].code, code::ASSET_UNKNOWN);
        assert_eq!(
            undeclared[0].errors[0].path,
            "steps[0].params.condition.all[0]"
        );
        let declared: std::collections::BTreeSet<String> =
            ["ext.a".to_string()].into_iter().collect();
        let ok = prepare_with_external(&[file("daily", Some(text))], &declared);
        assert!(ok[0].errors.is_empty(), "{:?}", ok[0].errors);
    }

    #[test]
    fn prepare_ignores_paths_that_are_not_pipeline_files() {
        let f = PipelineFile {
            path: "pipelines/notes.md".into(),
            blob_sha: "b".repeat(40),
            text: Some("x".into()),
        };
        assert!(prepare(&[f]).is_empty());
    }
}
