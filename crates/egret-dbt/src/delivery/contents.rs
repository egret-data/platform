//! The stored set of a release: the merged pull requests whose commit it contains.
//!
//! A set is complete or it is not stored.

use super::graph::{commit_id, CommitId, History};
use chrono::{DateTime, Utc};
use egret_metastore::Db;
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};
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

/// Which of `asked` are in the stored set of each of `releases`, whatever the state of its row
/// ([`Contents::stored`](super::stage::Contents::stored) says what the state means). A release
/// without a row, without a set or with none of them has no entry. The sets stay in the
/// database.
///
/// Each set is read once and hash-joined: `= ANY(change_requests)` per pull request asked about
/// would read the whole array from its TOAST table for every pair of release and pull request.
pub async fn members(
    db: &Db,
    releases: &[Uuid],
    asked: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, sqlx::Error> {
    let found: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT c.release_id, held.id FROM dbt.release_contents c \
         CROSS JOIN LATERAL unnest(c.change_requests) AS held(id) \
         JOIN unnest($2::uuid[]) AS asked(id) ON asked.id = held.id \
         WHERE c.release_id = ANY($1)",
    )
    .bind(releases)
    .bind(asked)
    .fetch_all(&db.pool)
    .await?;
    let mut sets: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (release, cr) in found {
        sets.entry(release).or_default().insert(cr);
    }
    Ok(sets)
}

/// A pull request merged at `merged_at` may be part of every release made since then, or since
/// ten minutes before (the clocks of the host and of Egret differ): their sets are old. Several
/// merges within five minutes are read by one clone. Without a time from the host, every release.
pub(crate) async fn merge_recorded(
    tx: &mut PgConnection,
    project: Uuid,
    merged_at: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    let old: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.release_id FROM dbt.release_contents c \
         JOIN dbt.releases r ON r.id = c.release_id \
         WHERE c.project_id = $1 \
           AND ($2::timestamptz IS NULL OR r.created_at >= $2 - interval '10 minutes') \
         ORDER BY c.release_id FOR UPDATE OF c",
    )
    .bind(project)
    .bind(merged_at)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE dbt.release_contents SET \
           next_at = CASE WHEN state = 'due' THEN next_at ELSE now() + interval '5 minutes' END, \
           state = 'due', reason = NULL, marks = marks + 1, tries = 0 \
         WHERE release_id = ANY($1)",
    )
    .bind(old)
    .execute(tx)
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
