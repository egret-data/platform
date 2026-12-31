//! The stored set of a release: the merged pull requests whose commit it contains.
//!
//! A set is complete or it is not stored.

use super::graph::{commit_id, CommitId, History};
use chrono::{DateTime, Utc};
use egret_metastore::Db;
use sqlx::PgConnection;
use std::collections::HashSet;
use uuid::Uuid;

/// The merged pull requests of the dbt project with their merge commits.
pub(crate) async fn merged(
    tx: &mut PgConnection,
    project: Uuid,
) -> Result<Vec<(Uuid, CommitId)>, sqlx::Error> {
    let merged: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, merged_sha FROM dbt.change_requests \
         WHERE project_id = $1 AND status = 'merged' AND merged_sha IS NOT NULL",
    )
    .bind(project)
    .fetch_all(tx)
    .await?;
    Ok(merged
        .into_iter()
        .filter_map(|(id, sha)| Some((id, commit_id(&sha)?)))
        .collect())
}

/// Makes a row for each of `releases` that has none, due at `at`.
pub(crate) async fn need(db: &Db, releases: &[Uuid], at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    if releases.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO dbt.release_contents (release_id, project_id, state, next_at) \
         SELECT id, project_id, 'due', $2 FROM dbt.releases WHERE id = ANY($1) \
         ORDER BY id ON CONFLICT (release_id) DO NOTHING",
    )
    .bind(releases)
    .bind(at)
    .execute(&db.pool)
    .await?;
    Ok(())
}

/// The merged pull requests of the dbt project whose merge commit is in `history`.
pub(crate) async fn merged_in(
    tx: &mut PgConnection,
    project: Uuid,
    history: &HashSet<CommitId>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    Ok(merged(tx, project)
        .await?
        .into_iter()
        .filter(|(_, commit)| history.contains(commit))
        .map(|(id, _)| id)
        .collect())
}

/// The row of a release that has just been made, from the history its clone gave.
pub(crate) async fn store_new(
    tx: &mut PgConnection,
    project: Uuid,
    release: Uuid,
    history: &History,
) -> Result<(), sqlx::Error> {
    let (set, state, reason) = match history {
        History::Known(h) => (Some(merged_in(tx, project, h).await?), "ready", None),
        History::TooLong => (None, "failed", Some("history_too_long")),
        History::Unreadable => (None, "due", None),
    };
    sqlx::query(
        "INSERT INTO dbt.release_contents \
           (release_id, project_id, change_requests, state, reason, next_at, computed_at) \
         VALUES ($1, $2, $3, $4, $5, CASE WHEN $4 = 'due' THEN now() END, \
                 CASE WHEN $3::uuid[] IS NOT NULL THEN now() END)",
    )
    .bind(release)
    .bind(project)
    .bind(set)
    .bind(state)
    .bind(reason)
    .execute(tx)
    .await?;
    Ok(())
}
