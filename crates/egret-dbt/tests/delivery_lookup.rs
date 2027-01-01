//! The lookup of pull requests in the stored sets of releases answers what the form it replaced
//! answered, on generated rows that are ready, due, failed and missing, with reverts.

mod common;

use std::collections::{HashMap, HashSet};

use common::scale::{seed_scale, Scale, Seeded};
use common::Fixture;
use egret_dbt::delivery::contents::members;
use egret_dbt::delivery::stage::{stage, Contents, Env, EnvKind, Revert, Stage};
use uuid::Uuid;

/// The lookup until 2027-01: one read of the whole array for every pair.
const OLD: &str = "SELECT c.release_id, asked.id FROM dbt.release_contents c \
     CROSS JOIN unnest($2::uuid[]) AS asked(id) \
     WHERE c.release_id = ANY($1) AND asked.id = ANY(c.change_requests)";

const SCALE: Scale = Scale {
    issues: 500,
    pull_requests: 400,
    releases: 160,
};
const ROUNDS: i64 = 12;

/// A pinned release: dbt project, environment type, release, whether it has a set, its state.
type Pin = (Uuid, String, Option<Uuid>, bool, Option<String>);

async fn old_members(
    fx: &Fixture,
    releases: &[Uuid],
    asked: &[Uuid],
) -> HashMap<Uuid, HashSet<Uuid>> {
    let mut sets: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (release, cr) in sqlx::query_as::<_, (Uuid, Uuid)>(OLD)
        .bind(releases)
        .bind(asked)
        .fetch_all(&fx.db.pool)
        .await
        .expect("old lookup")
    {
        sets.entry(release).or_default().insert(cr);
    }
    sets
}

/// New rows of release contents, reverts and pins, decided by hashes of `round`.
async fn shuffle(fx: &Fixture, main: &Seeded, round: i64) {
    for sql in [
        "DELETE FROM dbt.release_contents c USING dbt.projects p \
         WHERE p.id = c.project_id AND p.workspace_id = $1 AND $2::bigint >= 0",
        // Kind of row: 0-3 ready, 4 due with a set, 5 due never read, 6 failed with a set,
        // 7 failed never read, 8 no row. A set holds about two in three pull requests.
        "INSERT INTO dbt.release_contents \
           (release_id, project_id, change_requests, state, reason, next_at, computed_at) \
         SELECT r.id, r.project_id, \
           CASE WHEN k.kind NOT IN (5, 7) THEN ARRAY( \
             SELECT c.id FROM dbt.change_requests c WHERE c.project_id = r.project_id \
               AND abs(hashtextextended(c.id::text || r.id::text, $2) % 3) > 0) END, \
           CASE WHEN k.kind < 4 THEN 'ready' WHEN k.kind < 6 THEN 'due' ELSE 'failed' END, \
           CASE WHEN k.kind IN (6, 7) THEN 'unreachable' END, \
           CASE WHEN k.kind IN (4, 5) THEN now() END, \
           CASE WHEN k.kind NOT IN (5, 7) THEN now() END \
         FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id, \
           LATERAL (SELECT abs(hashtextextended(r.id::text, $2) % 9) AS kind) k \
         WHERE p.workspace_id = $1 AND k.kind < 8",
        // Reverts of merged pull requests, chains included.
        "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
         SELECT a.id, b.id, a.project_id FROM dbt.change_requests a \
         JOIN dbt.projects p ON p.id = a.project_id \
         JOIN dbt.change_requests b ON b.project_id = a.project_id AND b.number = a.number - 1 \
         WHERE p.workspace_id = $1 AND abs(hashtextextended(a.id::text, $2) % 17) = 0 \
         ON CONFLICT DO NOTHING",
        // One pin in six is empty.
        "UPDATE dbt.environments e SET release_id = CASE \
           WHEN abs(hashtextextended(e.id::text, $2) % 6) > 0 THEN ( \
             SELECT r.id FROM dbt.releases r WHERE r.project_id = e.project_id \
             ORDER BY hashtextextended(r.id::text || e.id::text, $2) LIMIT 1) END \
         FROM dbt.projects p WHERE p.id = e.project_id AND p.workspace_id = $1",
    ] {
        sqlx::query(sql)
            .bind(main.ws.0)
            .bind(round)
            .execute(&fx.db.pool)
            .await
            .unwrap_or_else(|e| panic!("round {round}: {e}\n{sql}"));
    }
}

/// [`egret_dbt::delivery::read::stages`] as it was, on the old lookup.
async fn old_stages(fx: &Fixture, merged: &[(Uuid, Uuid)]) -> HashMap<Uuid, Stage> {
    let projects: Vec<Uuid> = merged
        .iter()
        .map(|m| m.0)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let pins: Vec<Pin> = sqlx::query_as(
        "SELECT e.project_id, e.deployment_type, e.release_id, c.change_requests IS NOT NULL, \
                c.state \
         FROM dbt.environments e LEFT JOIN dbt.release_contents c ON c.release_id = e.release_id \
         WHERE e.project_id = ANY($1)",
    )
    .bind(&projects)
    .fetch_all(&fx.db.pool)
    .await
    .expect("pins");
    let reverts: Vec<Revert> = sqlx::query_as::<_, (Uuid, i32, Uuid)>(
        "SELECT r.change_request_id, c.number, r.reverts_id FROM dbt.change_request_reverts r \
         JOIN dbt.change_requests c ON c.id = r.change_request_id AND c.project_id = r.project_id \
         WHERE r.project_id = ANY($1) AND c.status = 'merged'",
    )
    .bind(&projects)
    .fetch_all(&fx.db.pool)
    .await
    .expect("reverts")
    .into_iter()
    .map(|(by, by_number, of)| Revert { by, by_number, of })
    .collect();
    let releases: Vec<Uuid> = pins.iter().filter_map(|p| p.2).collect();
    let asked: Vec<Uuid> = merged
        .iter()
        .map(|m| m.1)
        .chain(reverts.iter().map(|r| r.by))
        .collect();
    let sets = old_members(fx, &releases, &asked).await;
    let mut envs: HashMap<Uuid, Vec<Env>> = HashMap::new();
    for (project, kind, release, read, state) in pins {
        let kind = match kind.as_str() {
            "production" => EnvKind::Production,
            _ => EnvKind::Staging,
        };
        let contents = release.map_or(Contents::NoRelease, |release| {
            let set = read.then(|| sets.get(&release).cloned().unwrap_or_default());
            Contents::stored(state.as_deref(), set)
        });
        envs.entry(project)
            .or_default()
            .push(Env { kind, contents });
    }
    merged
        .iter()
        .filter_map(|(project, cr)| Some((*cr, stage(*cr, envs.get(project)?, &reverts)?)))
        .collect()
}

#[tokio::test]
async fn answers_are_those_of_the_lookup_it_replaced() {
    let fx = Fixture::new().await;
    let (main, _) = seed_scale(&fx, SCALE).await;
    let merged: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT c.project_id, c.id FROM dbt.change_requests c \
         JOIN dbt.projects p ON p.id = c.project_id \
         WHERE p.workspace_id = $1 AND c.status = 'merged'",
    )
    .bind(main.ws.0)
    .fetch_all(&fx.db.pool)
    .await
    .expect("merged");
    assert_eq!(merged.len() as i64, SCALE.pull_requests);

    let mut seen = HashSet::new();
    for round in 0..ROUNDS {
        shuffle(&fx, &main, round).await;

        // Every release, the ones without a row too; one asked twice and one nobody holds.
        let releases: Vec<Uuid> = sqlx::query_scalar(
            "SELECT r.id FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
             WHERE p.workspace_id = $1",
        )
        .bind(main.ws.0)
        .fetch_all(&fx.db.pool)
        .await
        .expect("releases");
        let mut asked: Vec<Uuid> = merged.iter().map(|m| m.1).step_by(3).collect();
        asked.extend([asked[0], Uuid::new_v4()]);
        let old = old_members(&fx, &releases, &asked).await;
        assert!(!old.is_empty(), "round {round}: nothing to compare");
        let new = members(&fx.db, &releases, &asked).await.expect("lookup");
        assert_eq!(new, old, "round {round}");

        let old = old_stages(&fx, &merged).await;
        let new = egret_dbt::delivery::read::stages(&fx.db, main.ws.0, &merged)
            .await
            .expect("stages");
        assert_eq!(new, old, "round {round}");
        seen.extend(new.values().map(|s| format!("{:?}", s.delivery)));
    }
    // The generated rows reach every stage.
    assert_eq!(seen.len(), 5, "{seen:?}");
    let none = members(&fx.db, &[], &[]).await.expect("empty");
    assert!(none.is_empty());
}
