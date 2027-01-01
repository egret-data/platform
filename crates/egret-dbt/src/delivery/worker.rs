//! Reads what releases made earlier contain: the pinned ones that have no set yet, and the sets
//! a late merge made old.
//!
//! One clone serves all releases of a dbt project. A claim on the rows, with a lease, keeps a
//! second worker away; nothing is locked and no transaction is open while git runs.

use super::graph::{CommitId, Graph};
use super::{contents, reverts};
use crate::git::{GitCredential, HistoryReader, ReadError, HISTORY_CLONE_PREFIX};
use crate::routes::DbtState;
use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Rows of one dbt project that one clone writes.
const BATCH: i64 = 500;
const LEASE: Duration = Duration::minutes(5);
/// Waits before the next try, by the number of tries so far; then the daily one.
const RETRY: [Duration; 4] = [
    Duration::minutes(1),
    Duration::minutes(5),
    Duration::minutes(30),
    Duration::minutes(120),
];
const MAX_TRIES: i16 = 5;
/// Projects cloned at once by one process, so that one slow repository does not hold up the
/// others. Never two clones of one project.
// Shared by all workspaces: four slow repositories delay every other project by up to the time
// limit of a clone. A lane that panics is not started again.
const LANES: usize = 4;
const EVERY: std::time::Duration = std::time::Duration::from_secs(30);
const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);
/// Temp folders of this server's git work, by name before the UUID, with an age no live one
/// reaches: another server on the same host may be using a younger one. A release clone may
/// take many clone time limits (one per pipeline file).
const LEFTOVERS: [(&str, std::time::Duration); 4] = [
    ("egret-dbt", HOUR), // holds the SSH private key of a probe
    (HISTORY_CLONE_PREFIX, HOUR),
    ("egret-dbt-sub", HOUR),
    ("egret-dbt-rel", std::time::Duration::from_secs(8 * 3600)),
];

#[derive(Clone)]
pub struct Worker {
    pub st: DbtState,
    pub reader: Arc<dyn HistoryReader>,
}

struct Claim {
    project: Uuid,
    token: Uuid,
    /// `marks` of each row when it was claimed.
    marks: HashMap<Uuid, i32>,
}

/// A row may be taken at `$1`: due, or unreachable and pinned by an environment.
const ELIGIBLE: &str = "c.next_at <= $1 AND (c.state = 'due' OR (c.state = 'failed' \
    AND c.reason = 'unreachable' \
    AND EXISTS (SELECT 1 FROM dbt.environments e WHERE e.release_id = c.release_id)))";
const PINNED: &str = "EXISTS (SELECT 1 FROM dbt.environments e WHERE e.release_id = c.release_id)";

impl Worker {
    /// Works on one dbt project; `false`: there was nothing to do.
    pub async fn tick(&self, now: DateTime<Utc>) -> bool {
        match self.try_tick(now).await {
            Ok(worked) => worked,
            Err(e) => {
                tracing::warn!(error = %e, "dbt delivery: the worker could not use the database");
                false
            }
        }
    }

    async fn try_tick(&self, now: DateTime<Utc>) -> Result<bool, sqlx::Error> {
        let unread: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT e.release_id FROM dbt.environments e \
             WHERE e.release_id IS NOT NULL AND NOT EXISTS \
               (SELECT 1 FROM dbt.release_contents c WHERE c.release_id = e.release_id) \
             LIMIT $1",
        )
        .bind(BATCH)
        .fetch_all(&self.st.changes.db.pool)
        .await?;
        contents::need(&self.st.changes.db, &unread, now).await?;
        // The queue of old descriptions is a side job: its failure must not stop the releases.
        let queued = reverts::read_queued(&self.st.changes.db)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "dbt delivery: the queued reverts were not read");
                false
            });
        let Some(claim) = self.claim(now).await? else {
            return Ok(queued);
        };
        let read = self.read(claim.project).await?;
        self.write(&claim, read, now).await?;
        Ok(true)
    }

    async fn claim(&self, now: DateTime<Utc>) -> Result<Option<Claim>, sqlx::Error> {
        let pool = &self.st.changes.db.pool;
        let projects: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT c.project_id FROM dbt.release_contents c \
             WHERE {ELIGIBLE} AND NOT EXISTS (SELECT 1 FROM dbt.release_contents l \
                     WHERE l.project_id = c.project_id AND l.lease_until > $1) \
             GROUP BY c.project_id ORDER BY bool_or({PINNED}) DESC, min(c.next_at) LIMIT 20"
        )))
        .bind(now)
        .fetch_all(pool)
        .await?;
        for project in projects {
            let mut tx = pool.begin().await?;
            let mine: bool = sqlx::query_scalar(
                "SELECT pg_try_advisory_xact_lock(hashtextextended('dbt-release-contents:' || $1::text, 0))",
            )
            .bind(project)
            .fetch_one(&mut *tx)
            .await?;
            if !mine {
                continue;
            }
            let leased: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM dbt.release_contents \
                 WHERE project_id = $1 AND lease_until > $2)",
            )
            .bind(project)
            .bind(now)
            .fetch_one(&mut *tx)
            .await?;
            if leased {
                continue;
            }
            let chosen: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT c.release_id FROM dbt.release_contents c \
                 WHERE {ELIGIBLE} AND c.project_id = $2 \
                 ORDER BY {PINNED} DESC, c.next_at LIMIT $3"
            )))
            .bind(now)
            .bind(project)
            .bind(BATCH)
            .fetch_all(&mut *tx)
            .await?;
            // Locked in the order a merge locks them, so the two cannot deadlock.
            sqlx::query(
                "SELECT release_id FROM dbt.release_contents WHERE release_id = ANY($1) \
                 ORDER BY release_id FOR UPDATE",
            )
            .bind(&chosen)
            .execute(&mut *tx)
            .await?;
            let token = Uuid::new_v4();
            let marks: Vec<(Uuid, i32)> = sqlx::query_as(
                "UPDATE dbt.release_contents SET claim_token = $2, lease_until = $3 \
                 WHERE release_id = ANY($1) RETURNING release_id, marks",
            )
            .bind(&chosen)
            .bind(token)
            .bind(now + LEASE)
            .fetch_all(&mut *tx)
            .await?;
            if marks.is_empty() {
                continue;
            }
            tx.commit().await?;
            return Ok(Some(Claim {
                project,
                token,
                marks: marks.into_iter().collect(),
            }));
        }
        Ok(None)
    }

    /// The commits of the project's default branch. No transaction is open here.
    async fn read(&self, project: Uuid) -> Result<Result<Graph, ReadError>, sqlx::Error> {
        let (ws, url, branch, secret): (Uuid, String, String, Option<Uuid>) = sqlx::query_as(
            "SELECT workspace_id, repo_url, default_branch, git_secret_id \
             FROM dbt.projects WHERE id = $1",
        )
        .bind(project)
        .fetch_one(&self.st.changes.db.pool)
        .await?;
        let cred: Option<GitCredential> = match secret {
            Some(id) => match crate::projects::credential(&self.st, ws, id).await {
                Ok(c) => c,
                Err(e) => return Ok(Err(ReadError::Unreachable(e))),
            },
            None => None,
        };
        Ok(self
            .reader
            .graph(
                &url,
                &branch,
                cred.as_ref(),
                &self.st.egress_policy,
                &*self.st.resolver,
            )
            .await)
    }

    /// Which merged pull requests each claimed release contains (`None`: its commit is not in
    /// the history). A long history takes a while: no transaction is open and no row is locked,
    /// and the walk runs off the async threads.
    async fn walk(
        &self,
        claim: &Claim,
        graph: Graph,
    ) -> Result<HashMap<Uuid, Option<Vec<Uuid>>>, sqlx::Error> {
        let pool = &self.st.changes.db.pool;
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT c.release_id, r.sha FROM dbt.release_contents c \
             JOIN dbt.releases r ON r.id = c.release_id \
             WHERE c.project_id = $1 AND c.claim_token = $2",
        )
        .bind(claim.project)
        .bind(claim.token)
        .fetch_all(pool)
        .await?;
        // A merge recorded after this statement marks the row, so it is read again.
        let merged = contents::merged(&mut *pool.acquire().await?, claim.project).await?;
        tokio::task::spawn_blocking(move || {
            let wanted: Vec<CommitId> = merged.iter().map(|(_, c)| *c).collect();
            rows.into_iter()
                .map(|(release, sha)| {
                    let set = graph.contained(&sha, &wanted).map(|found| {
                        merged
                            .iter()
                            .zip(found)
                            .filter_map(|((id, _), found)| found.then_some(*id))
                            .collect()
                    });
                    (release, set)
                })
                .collect()
        })
        .await
        .map_err(|e| sqlx::Error::Io(std::io::Error::other(e)))
    }

    /// Writes what was read into the rows that still carry the claim: a worker whose lease ran
    /// out and was taken over changes nothing.
    async fn write(
        &self,
        claim: &Claim,
        read: Result<Graph, ReadError>,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let read = match read {
            Ok(graph) => Ok(self.walk(claim, graph).await?),
            Err(e) => Err(e),
        };
        let mut tx = self.st.changes.db.pool.begin().await?;
        let rows: Vec<(Uuid, i32, i16)> = sqlx::query_as(
            "SELECT c.release_id, c.marks, c.tries FROM dbt.release_contents c \
             WHERE c.project_id = $1 AND c.claim_token = $2 \
             ORDER BY c.release_id FOR UPDATE OF c",
        )
        .bind(claim.project)
        .bind(claim.token)
        .fetch_all(&mut *tx)
        .await?;
        for (release, marks, tries) in rows {
            // A merge recorded while git ran: what was read may be older than it.
            let marked = claim.marks.get(&release) != Some(&marks);
            let again = Some(now + Duration::minutes(5));
            let (set, state, reason, next_at, tries) = match &read {
                Ok(walked) => match walked.get(&release) {
                    Some(Some(set)) => match marked {
                        false => (Some(set.clone()), "ready", None, None, 0),
                        true => (Some(set.clone()), "due", None, again, 0),
                    },
                    Some(None) if !marked => (None, "failed", Some("commit_gone"), None, 0),
                    _ => (None, "due", None, again, 0),
                },
                Err(ReadError::TooLong) if marked => (None, "due", None, again, 0),
                Err(ReadError::TooLong) => (None, "failed", Some("history_too_long"), None, 0),
                Err(ReadError::Unreachable(_)) => {
                    let tries = (tries + 1).min(MAX_TRIES);
                    match RETRY.get(tries as usize - 1) {
                        Some(wait) => (None, "due", None, Some(now + *wait), tries),
                        None => (
                            None,
                            "failed",
                            Some("unreachable"),
                            Some(now + Duration::days(1)),
                            tries,
                        ),
                    }
                }
            };
            sqlx::query(
                "UPDATE dbt.release_contents SET \
                   change_requests = COALESCE($2, change_requests), \
                   computed_at = CASE WHEN $2::uuid[] IS NULL THEN computed_at ELSE $7 END, \
                   state = $3, reason = $4, next_at = $5, tries = $6, \
                   claim_token = NULL, lease_until = NULL \
                 WHERE release_id = $1",
            )
            .bind(release)
            .bind(set)
            .bind(state)
            .bind(reason)
            .bind(next_at)
            .bind(tries)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        if let Err(e) = &read {
            tracing::warn!(project = %claim.project, error = ?e, "dbt delivery: the repository was not read");
        }
        tx.commit().await
    }
}

/// Removes the temp folders a killed process left in `tmp`.
pub fn remove_leftovers(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(limit) = name.to_str().and_then(leftover_age) else {
            continue;
        };
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > limit);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The age at which a folder of this name is a leftover; `None`: not one of ours.
fn leftover_age(name: &str) -> Option<std::time::Duration> {
    LEFTOVERS.iter().find_map(|(prefix, age)| {
        let id = name.strip_prefix(prefix)?.strip_prefix('-')?;
        (id.len() == 36 && Uuid::try_parse(id).is_ok()).then_some(*age)
    })
}

/// Ticks every 30 seconds, and again at once while there is work, until `stop`. A tick cut off
/// by `stop` takes its git processes and clone folder with it; its claim ends with the lease.
pub fn spawn(w: Worker, stop: CancellationToken) {
    let sweep = stop.clone();
    tokio::spawn(async move {
        loop {
            // At once at start, then hourly: what is too young now gets old.
            remove_leftovers(&std::env::temp_dir());
            tokio::select! {
                () = sweep.cancelled() => return,
                () = tokio::time::sleep(HOUR) => {}
            }
        }
    });
    for _ in 0..LANES {
        let (w, stop) = (w.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                let worked = tokio::select! {
                    () = stop.cancelled() => return,
                    worked = w.tick(Utc::now()) => worked,
                };
                if !worked {
                    tokio::select! {
                        () = stop.cancelled() => return,
                        () = tokio::time::sleep(EVERY) => {}
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::remove_leftovers;

    /// Old folders of every kind of git work go; young ones and other names stay.
    #[cfg(unix)]
    #[test]
    fn old_temp_folders_of_git_are_removed() {
        let tmp = std::env::temp_dir().join(format!("egret-dbt-t-{}", uuid::Uuid::new_v4()));
        let id = uuid::Uuid::new_v4();
        let make = |name: String, hours: u64| {
            let dir = tmp.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("id"), "key").unwrap();
            let age = std::time::Duration::from_secs(hours * 3600 + 60);
            std::fs::File::open(&dir)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - age)
                .unwrap();
            dir
        };
        let gone = [
            make(format!("egret-dbt-{id}"), 1),
            make(format!("egret-dbt-hist-{id}"), 1),
            make(format!("egret-dbt-sub-{id}"), 1),
            make(format!("egret-dbt-rel-{id}"), 8),
        ];
        let kept = [
            make(format!("egret-dbt-{}", uuid::Uuid::new_v4()), 0),
            make(format!("egret-dbt-rel-{}", uuid::Uuid::new_v4()), 2),
            make(format!("egret-dbt-wrap-{id}"), 9),
            make("egret-dbt-notes".to_string(), 9),
        ];
        remove_leftovers(&tmp);
        for dir in gone {
            assert!(!dir.exists(), "{dir:?} was kept");
        }
        for dir in kept {
            assert!(dir.exists(), "{dir:?} was removed");
        }
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
