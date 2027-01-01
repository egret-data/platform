//! The issues a deployment brings and takes back (A10 T9.1): what the release it deploys
//! contains, compared with what the release the environment ran before contained.

use crate::delivery::stage::{counts, Contents, Revert};
use crate::planning::errors::StoreError;
use crate::planning::read::load_issue_refs;
use chrono::{DateTime, Utc};
use egret_dbt_api::{DbtDeploymentIssues, DbtDeploymentIssuesState as State};
use egret_metastore::Db;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The most issues one list names.
const LIMIT: usize = 100;

/// `None`: no such deployment of this dbt project in this workspace.
///
/// The answer is a list only when both releases are `ready`. A release that is not is
/// `pending` until the worker has it: one that was never read is asked for at `now`, and one
/// given up on as unreachable is asked for again once its waiting time is over. The number of queries does not depend on the number of issues.
pub async fn issues(
    db: &Db,
    ws: Uuid,
    project: Uuid,
    deployment: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<DbtDeploymentIssues>, StoreError> {
    let found: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT d.release_id, d.from_release_id FROM dbt.deployments d \
         JOIN dbt.projects p ON p.id = d.project_id \
         WHERE p.workspace_id = $1 AND p.id = $2 AND d.id = $3",
    )
    .bind(ws)
    .bind(project)
    .bind(deployment)
    .fetch_optional(&db.pool)
    .await
    .map_err(StoreError::Db)?;
    let Some((new, old)) = found else {
        return Ok(None);
    };
    if old == Some(new) {
        return Ok(Some(DbtDeploymentIssues {
            same_release: true,
            ..none(State::Ready)
        }));
    }

    let releases: Vec<Uuid> = std::iter::once(new).chain(old).collect();
    // No environment may run such a release any more, so only a page brings it back. The
    // tries stay as they are: one read, and a failure waits again. Only one of many readers
    // changes the row.
    sqlx::query(
        // Locked in the order a merge and the worker lock them, so they cannot deadlock.
        "WITH waited AS (SELECT release_id FROM dbt.release_contents \
           WHERE release_id = ANY($1) AND state = 'failed' AND reason = 'unreachable' \
             AND next_at <= $2 \
           ORDER BY release_id FOR UPDATE) \
         UPDATE dbt.release_contents c SET state = 'due', reason = NULL, next_at = $2 \
         FROM waited WHERE c.release_id = waited.release_id",
    )
    .bind(&releases)
    .bind(now)
    .execute(&db.pool)
    .await
    .map_err(StoreError::Db)?;
    let rows: Vec<(Uuid, bool, String)> = sqlx::query_as(
        "SELECT release_id, change_requests IS NOT NULL, state \
         FROM dbt.release_contents WHERE release_id = ANY($1)",
    )
    .bind(&releases)
    .fetch_all(&db.pool)
    .await
    .map_err(StoreError::Db)?;
    if rows.iter().any(|(_, _, state)| state == "failed") {
        return Ok(Some(none(State::Unavailable)));
    }
    let missing: Vec<Uuid> = releases
        .iter()
        .copied()
        .filter(|release| rows.iter().all(|row| row.0 != *release))
        .collect();
    let old_or_unread = rows.iter().any(|(_, read, state)| {
        let contents = Contents::stored(Some(state), read.then(HashSet::new));
        !matches!(contents, Contents::Known(_))
    });
    if !missing.is_empty() || old_or_unread {
        crate::delivery::contents::need(db, &missing, now)
            .await
            .map_err(StoreError::Db)?;
        return Ok(Some(none(State::Pending)));
    }

    // The pull requests of the live issues, and the reverts that may cancel them.
    let links: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT DISTINCT l.change_request_id, i.number FROM dbt.plan_links l \
         JOIN dbt.plan_issues i \
           ON i.id = l.issue_id AND i.workspace_id = l.workspace_id AND i.deleted_at IS NULL \
         WHERE l.workspace_id = $1 AND l.project_id = $2",
    )
    .bind(ws)
    .bind(project)
    .fetch_all(&db.pool)
    .await
    .map_err(StoreError::Db)?;
    let reverts: Vec<Revert> = sqlx::query_as::<_, (Uuid, i32, Uuid)>(
        "SELECT r.change_request_id, c.number, r.reverts_id \
         FROM dbt.change_request_reverts r \
         JOIN dbt.change_requests c \
           ON c.id = r.change_request_id AND c.project_id = r.project_id \
         WHERE r.project_id = $1 AND c.status = 'merged'",
    )
    .bind(project)
    .fetch_all(&db.pool)
    .await
    .map_err(StoreError::Db)?
    .into_iter()
    .map(|(by, by_number, of)| Revert { by, by_number, of })
    .collect();
    let asked: Vec<Uuid> = links
        .iter()
        .map(|link| link.0)
        .chain(reverts.iter().map(|r| r.by))
        .collect();
    let mut sets: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (release, cr) in sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT c.release_id, asked.id FROM dbt.release_contents c \
         CROSS JOIN unnest($2::uuid[]) AS asked(id) \
         WHERE c.release_id = ANY($1) AND asked.id = ANY(c.change_requests)",
    )
    .bind(&releases)
    .bind(&asked)
    .fetch_all(&db.pool)
    .await
    .map_err(StoreError::Db)?
    {
        sets.entry(release).or_default().insert(cr);
    }

    let in_release = |release: Option<Uuid>, cr: Uuid| {
        let set = release.and_then(|r| sets.get(&r));
        set.is_some_and(|set| counts(cr, &|c| set.contains(&c), &reverts))
    };
    let mut brings = BTreeSet::new();
    let mut takes_back = BTreeSet::new();
    for (cr, number) in links {
        match (in_release(Some(new), cr), in_release(old, cr)) {
            (true, false) => brings.insert(number),
            (false, true) => takes_back.insert(number),
            _ => false,
        };
    }
    takes_back.retain(|number| !brings.contains(number));

    let truncated = brings.len() > LIMIT || takes_back.len() > LIMIT;
    let first = |set: BTreeSet<i32>| -> Vec<i32> { set.into_iter().take(LIMIT).collect() };
    let (brings, takes_back) = (first(brings), first(takes_back));
    let numbers: Vec<i32> = brings.iter().chain(&takes_back).copied().collect();
    let refs = load_issue_refs(db, ws, &numbers).await?;
    let named = |numbers: Vec<i32>| {
        numbers
            .iter()
            .filter_map(|n| refs.get(n).cloned())
            .collect()
    };
    Ok(Some(DbtDeploymentIssues {
        brings: named(brings),
        takes_back: named(takes_back),
        truncated,
        ..none(State::Ready)
    }))
}

fn none(state: State) -> DbtDeploymentIssues {
    DbtDeploymentIssues {
        state,
        same_release: false,
        brings: Vec::new(),
        takes_back: Vec::new(),
        truncated: false,
    }
}
