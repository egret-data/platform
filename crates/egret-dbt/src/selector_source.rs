//! Which manifest a selector preview reads. Only stored ones: a release's cached
//! `dbt.release_manifests` row, or the manifest of an environment's newest successful run. Nothing
//! is compiled here, so a ref nobody has compiled yet is 409 `manifest_unavailable`, not a wait.

use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::DbtProjectDto;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;

/// Bigger than this is not parsed on a request (11 MiB is what a session takes; this is 3x).
pub(crate) const MAX_MANIFEST: usize = 32 * 1024 * 1024;

pub(crate) struct Resolved {
    pub manifest: Vec<u8>,
    pub git_ref: String,
    pub sha: String,
}

#[derive(Debug, PartialEq)]
pub(crate) enum RefSpec {
    Release(i32),
    Branch(String),
}

pub(crate) fn parse_ref(raw: &str) -> Result<RefSpec, &'static str> {
    const WHY: &str = "ref is `release:<n>` or `branch:<name>`";
    match raw.split_once(':') {
        Some(("release", n)) => match n.parse::<i32>() {
            Ok(n) if n > 0 => Ok(RefSpec::Release(n)),
            _ => Err(WHY),
        },
        Some(("branch", b)) if !b.is_empty() && b.len() <= 255 => {
            Ok(RefSpec::Branch(b.to_string()))
        }
        _ => Err(WHY),
    }
}

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(Error::Internal(e.into()))
}

/// A size the database reports (`i64`) over the cap, or one that is not a size at all.
fn too_big(size: i64) -> bool {
    usize::try_from(size).map_or(true, |s| s > MAX_MANIFEST)
}

fn unavailable() -> ApiError<DbtHttpError> {
    ApiError::Domain(DbtHttpError::ManifestUnavailable)
}

/// `ref`, else the release `env` is pinned to (or, unpinned, its newest successful run), else the
/// project's newest release. A ref or environment of another project or workspace is 404.
pub(crate) async fn resolve(
    st: &DbtState,
    ws: Uuid,
    project: &DbtProjectDto,
    git_ref: Option<&str>,
    env: Option<Uuid>,
) -> DbtResult<Resolved> {
    let db = st.projects.db();
    let pool = &db.pool;
    let spec = match git_ref {
        Some(r) => {
            Some(parse_ref(r).map_err(|why| ApiError::Domain(DbtHttpError::Validation(why)))?)
        }
        None => None,
    };
    match spec {
        Some(RefSpec::Release(n)) => {
            let row: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT r.id, r.sha FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
                 WHERE p.workspace_id = $1 AND p.id = $2 AND r.number = $3",
            )
            .bind(ws)
            .bind(project.id)
            .bind(n)
            .fetch_optional(pool)
            .await
            .map_err(internal)?;
            let (id, sha) =
                row.ok_or_else(|| ApiError::from(Error::NotFound("dbt release".into())))?;
            return release_manifest(st, id, format!("release:{n}"), sha).await;
        }
        // Only the default branch has releases to read; compiling any other branch is not done
        // on a request.
        Some(RefSpec::Branch(b)) if b != project.default_branch => return Err(unavailable()),
        Some(RefSpec::Branch(_)) => return latest(st, ws, project.id).await,
        None => {}
    }
    let Some(env) = env else {
        return latest(st, ws, project.id).await;
    };
    let pinned: Option<(Option<Uuid>,)> = sqlx::query_as(
        "SELECT e.release_id FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
         WHERE p.workspace_id = $1 AND p.id = $2 AND e.id = $3",
    )
    .bind(ws)
    .bind(project.id)
    .bind(env)
    .fetch_optional(pool)
    .await
    .map_err(internal)?;
    let (pinned,) =
        pinned.ok_or_else(|| ApiError::from(Error::NotFound("dbt environment".into())))?;
    if let Some(release) = pinned {
        let (number, sha): (i32, String) =
            sqlx::query_as("SELECT number, sha FROM dbt.releases WHERE id = $1")
                .bind(release)
                .fetch_one(pool)
                .await
                .map_err(internal)?;
        return release_manifest(st, release, format!("release:{number}"), sha).await;
    }
    // Not pinned: the newest successful run of *this* environment that kept a manifest, of any
    // deployment type (`env_state` is the production-only deferral state and is not used here).
    let run: Option<(Uuid, Option<String>, i64)> = sqlx::query_as(
        "SELECT r.id, r.git_sha, a.size FROM dbt.job_runs r \
         JOIN dbt.job_run_artifacts a ON a.run_id = r.id AND a.name = 'manifest.json' \
         JOIN dbt.projects p ON p.id = r.project_id \
         WHERE r.environment_id = $3 AND r.project_id = $2 AND p.workspace_id = $1 \
           AND r.status = 'success' \
         ORDER BY r.finished_at DESC NULLS LAST, r.id DESC LIMIT 1",
    )
    .bind(ws)
    .bind(project.id)
    .bind(env)
    .fetch_optional(pool)
    .await
    .map_err(internal)?;
    let (run_id, git_sha, size) = run.ok_or_else(unavailable)?;
    // `source.sha` is a required string in the schema: a run that recorded no commit has nothing
    // honest to put there, so it is as good as no manifest. Checked before the manifest is read.
    let Some(sha) = git_sha.filter(|s| !s.is_empty()) else {
        tracing::warn!(%run_id, "selector preview: the run recorded no git sha");
        return Err(unavailable());
    };
    if too_big(size) {
        tracing::warn!(%run_id, size, "selector preview: the run's manifest is over the size cap");
        return Err(unavailable());
    }
    let manifest = st
        .jobs
        .repo
        .state_manifest(run_id)
        .await?
        .ok_or_else(unavailable)?;
    Ok(Resolved {
        manifest,
        git_ref: format!("branch:{}", project.default_branch),
        sha,
    })
}

async fn latest(st: &DbtState, ws: Uuid, project: Uuid) -> DbtResult<Resolved> {
    let row: Option<(Uuid, i32, String)> = sqlx::query_as(
        "SELECT r.id, r.number, r.sha FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
         WHERE p.workspace_id = $1 AND p.id = $2 ORDER BY r.number DESC LIMIT 1",
    )
    .bind(ws)
    .bind(project)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    let (id, number, sha) = row.ok_or_else(unavailable)?;
    release_manifest(st, id, format!("release:{number}"), sha).await
}

async fn release_manifest(
    st: &DbtState,
    release: Uuid,
    git_ref: String,
    sha: String,
) -> DbtResult<Resolved> {
    let size: Option<i64> = sqlx::query_scalar(
        "SELECT octet_length(content)::bigint FROM dbt.release_manifests WHERE release_id = $1",
    )
    .bind(release)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    if size.is_none_or(too_big) {
        // Normal: a release's manifest is compiled lazily, so most have none yet.
        tracing::debug!(%release, ?size, "selector preview: the release manifest is missing or over the size cap");
        return Err(unavailable());
    }
    let manifest: Vec<u8> =
        sqlx::query_scalar("SELECT content FROM dbt.release_manifests WHERE release_id = $1")
            .bind(release)
            .fetch_one(&st.projects.db().pool)
            .await
            .map_err(internal)?;
    Ok(Resolved {
        manifest,
        git_ref,
        sha,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ref_is_a_release_number_or_a_branch() {
        assert_eq!(parse_ref("release:3"), Ok(RefSpec::Release(3)));
        assert_eq!(parse_ref("branch:main"), Ok(RefSpec::Branch("main".into())));
        assert_eq!(
            parse_ref("branch:feat/x"),
            Ok(RefSpec::Branch("feat/x".into()))
        );
        for bad in [
            "",
            "release:",
            "release:0",
            "release:-1",
            "release:x",
            "branch:",
            "tag:v1",
            "main",
        ] {
            assert!(parse_ref(bad).is_err(), "{bad:?}");
        }
    }
}
