//! The stages of the merged pull requests of a page (A10 T5.5).

use crate::delivery::stage::{stage, Contents, Env, EnvKind, Revert, Stage};
use egret_metastore::Db;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The stage of each of `merged` (`(dbt project, change request)`), by change request. A pull
/// request of a dbt project without environments, or of another workspace, has none.
///
/// Three queries whatever the number of pull requests; the sets of the releases stay in the
/// database, which answers only which of the pull requests asked about are in them.
pub async fn stages(
    db: &Db,
    ws: Uuid,
    merged: &[(Uuid, Uuid)],
) -> Result<HashMap<Uuid, Stage>, sqlx::Error> {
    if merged.is_empty() {
        return Ok(HashMap::new());
    }
    let projects: Vec<Uuid> = merged
        .iter()
        .map(|(project, _)| *project)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    // What is pinned where. A release that was never read has no set.
    let pins: Vec<(Uuid, String, Option<Uuid>, bool, bool)> = sqlx::query_as(
        "SELECT e.project_id, e.deployment_type, e.release_id, c.change_requests IS NOT NULL, \
                COALESCE(c.state = 'ready', false) \
         FROM dbt.environments e \
         JOIN dbt.projects p ON p.id = e.project_id AND p.workspace_id = $1 \
         LEFT JOIN dbt.release_contents c ON c.release_id = e.release_id \
         WHERE e.project_id = ANY($2)",
    )
    .bind(ws)
    .bind(&projects)
    .fetch_all(&db.pool)
    .await?;

    let reverts: Vec<Revert> = sqlx::query_as::<_, (Uuid, i32, Uuid)>(
        "SELECT r.change_request_id, c.number, r.reverts_id \
         FROM dbt.change_request_reverts r \
         JOIN dbt.change_requests c \
           ON c.id = r.change_request_id AND c.project_id = r.project_id \
         WHERE r.project_id = ANY($1) AND c.status = 'merged'",
    )
    .bind(&projects)
    .fetch_all(&db.pool)
    .await?
    .into_iter()
    .map(|(by, by_number, of)| Revert { by, by_number, of })
    .collect();

    let releases: Vec<Uuid> = pins.iter().filter_map(|pin| pin.2).collect();
    let asked: Vec<Uuid> = merged
        .iter()
        .map(|(_, cr)| *cr)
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
    .await?
    {
        sets.entry(release).or_default().insert(cr);
    }

    let mut envs: HashMap<Uuid, Vec<Env>> = HashMap::new();
    for (project, kind, release, read, ready) in pins {
        let kind = if kind == "production" {
            EnvKind::Production
        } else {
            EnvKind::Staging
        };
        let contents = match release {
            None => Contents::NoRelease,
            Some(release) if read => {
                let set = sets.get(&release).cloned().unwrap_or_default();
                if ready {
                    Contents::Known(set)
                } else {
                    Contents::Old(set)
                }
            }
            Some(_) => Contents::Unknown,
        };
        envs.entry(project)
            .or_default()
            .push(Env { kind, contents });
    }
    Ok(merged
        .iter()
        .filter_map(|(project, cr)| {
            let said = stage(*cr, envs.get(project)?, &reverts)?;
            Some((*cr, said))
        })
        .collect())
}
