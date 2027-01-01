//! Commit statuses of CI runs, sent through an outbox: the runner writes a row, a ticker sends it
//! with retry and exponential backoff. A host that is down or a token that was revoked never
//! fails a CI run; the run only records `status_publish = failed` once the retries are spent.

use crate::change_store::ChangeRepo;
use crate::repo_write::NoWrite;
use std::sync::Arc;

use egret_core::{Error, Result};
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

use crate::githost::{GitHostFactory, StatusState};

/// How long a status of a marked connection waits before the host is asked again.
const HELD_S: i64 = 300;
/// How long after it was queued such a status is dropped.
const HELD_DAYS: i32 = 7;
/// Attempts before a status is given up (backoff: 5 s, 10 s, … capped at 15 min).
pub const MAX_ATTEMPTS: i32 = 8;
/// A claimed row is invisible to other tickers for this long.
const CLAIM_S: i64 = 120;

fn internal(e: sqlx::Error) -> Error {
    tracing::error!(error = %e, "ci status outbox: database error");
    Error::Internal(e.into())
}

/// Seconds to wait after the `attempts`-th failure.
pub fn backoff_s(attempts: i32) -> i64 {
    (5i64 << attempts.clamp(0, 10)).min(900)
}

#[derive(Clone)]
pub struct StatusOutbox {
    db: Db,
    secrets: egret_secrets::WorkspaceSecretStore,
    hosts: Arc<dyn GitHostFactory>,
    audit: egret_audit::AuditSink,
    /// `automation.browser_url` (else `public_url`); empty means statuses carry no link.
    public_url: String,
}

/// Why a status did not reach the host.
enum Unsent {
    /// The repository under the name is another one.
    Held,
    Failed(String),
}

impl From<String> for Unsent {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

impl From<&str> for Unsent {
    fn from(why: &str) -> Self {
        Self::Failed(why.into())
    }
}

#[derive(FromRow)]
struct Due {
    id: Uuid,
    project_id: Uuid,
    run_id: Option<Uuid>,
    sha: String,
    context: String,
    state: String,
    description: String,
    attempts: i32,
}

fn state_of(s: &str) -> StatusState {
    match s {
        "success" => StatusState::Success,
        "failure" => StatusState::Failure,
        "error" => StatusState::Error,
        _ => StatusState::Pending,
    }
}

impl StatusOutbox {
    pub fn new(
        db: Db,
        secrets: egret_secrets::WorkspaceSecretStore,
        hosts: Arc<dyn GitHostFactory>,
        audit: egret_audit::AuditSink,
    ) -> Self {
        Self {
            db,
            secrets,
            hosts,
            audit,
            public_url: String::new(),
        }
    }

    /// Statuses of a run link to its change request page under this base URL.
    pub fn with_public_url(mut self, url: &str) -> Self {
        self.public_url = url.trim().trim_end_matches('/').to_string();
        self
    }

    /// `<public_url>/pipelines/<slug>/changes/<project>/<n>` (the frontend route); `None` without a public URL or a run.
    async fn target_url(&self, d: &Due) -> Option<String> {
        if self.public_url.is_empty() {
            return None;
        }
        // A run links to its change request; a status without a run (`egret/review`) to the open
        // change request whose head is the commit.
        let (slug, n): (String, i32) = match d.run_id {
            Some(run) => sqlx::query_as(
                "SELECT w.slug, cr.number FROM dbt.ci_runs r \
                   JOIN dbt.change_requests cr ON cr.id = r.cr_id \
                   JOIN dbt.projects p ON p.id = r.project_id \
                   JOIN workspaces w ON w.id = p.workspace_id WHERE r.id = $1",
            )
            .bind(run)
            .fetch_optional(&self.db.pool)
            .await
            .ok()??,
            None => sqlx::query_as(
                "SELECT w.slug, cr.number FROM dbt.change_requests cr \
                   JOIN dbt.projects p ON p.id = cr.project_id \
                   JOIN workspaces w ON w.id = p.workspace_id \
                  WHERE cr.project_id = $1 AND cr.head_sha = $2 \
                  ORDER BY (cr.status = 'open') DESC, cr.number DESC LIMIT 1",
            )
            .bind(d.project_id)
            .bind(&d.sha)
            .fetch_optional(&self.db.pool)
            .await
            .ok()??,
        };
        Some(format!(
            "{}{}",
            self.public_url,
            crate::release_store::change_request_href(&slug, d.project_id, n)
        ))
    }

    /// Queues one status. Never fails the caller's work: an error is logged and dropped.
    pub async fn enqueue(
        &self,
        project: Uuid,
        run: Option<Uuid>,
        sha: &str,
        context: &str,
        state: &str,
        description: &str,
    ) {
        let desc: String = description.chars().take(140).collect();
        let r = sqlx::query(
            "INSERT INTO dbt.git_status_outbox (project_id, run_id, sha, context, state, description) \
             VALUES ($1,$2,$3,$4,$5,$6)",
        )
        .bind(project)
        .bind(run)
        .bind(sha)
        .bind(context)
        .bind(state)
        .bind(desc)
        .execute(&self.db.pool)
        .await;
        if let Err(e) = r {
            tracing::warn!(error = %e, "ci status outbox: could not queue a status");
        }
    }

    /// Sends what is due; returns how many reached the host.
    pub async fn tick(&self) -> Result<usize> {
        self.tick_for(None).await
    }

    /// Like `tick`, for one project only (tests share a database).
    pub async fn tick_for(&self, only: Option<Uuid>) -> Result<usize> {
        // A newer unsent status for the same commit and context replaces the older ones.
        sqlx::query(
            "UPDATE dbt.git_status_outbox o SET sent_at = now() \
              WHERE sent_at IS NULL AND EXISTS (SELECT 1 FROM dbt.git_status_outbox n \
                WHERE n.project_id = o.project_id AND n.sha = o.sha AND n.context = o.context \
                  AND n.sent_at IS NULL AND n.id <> o.id \
                  AND n.created_at > o.created_at) \
                AND ($1::uuid IS NULL OR project_id = $1)",
        )
        .bind(only)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        let due: Vec<Due> = sqlx::query_as(
            "UPDATE dbt.git_status_outbox SET next_at = now() + make_interval(secs => $1) \
              WHERE id IN (SELECT id FROM dbt.git_status_outbox \
                WHERE sent_at IS NULL AND attempts < $2 AND next_at <= now() \
                  AND ($3::uuid IS NULL OR project_id = $3) \
                ORDER BY next_at LIMIT 50 FOR UPDATE SKIP LOCKED) \
              RETURNING id, project_id, run_id, sha, context, state, description, attempts",
        )
        .bind(CLAIM_S as f64)
        .bind(MAX_ATTEMPTS)
        .bind(only)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut sent = 0;
        for d in due {
            match self.send(&d).await {
                Ok(()) => {
                    sent += 1;
                    self.done(&d).await?;
                }
                Err(Unsent::Held) => self.hold(&d).await?,
                Err(Unsent::Failed(why)) => self.failed(&d, &why).await?,
            }
        }
        Ok(sent)
    }

    /// Keeps a status for a marked connection without using up an attempt: it is sent once the
    /// original repository answers again, and dropped `HELD_DAYS` after it was queued.
    async fn hold(&self, d: &Due) -> Result<()> {
        let dropped: bool = sqlx::query_scalar(
            "UPDATE dbt.git_status_outbox SET next_at = now() + make_interval(secs => $2), \
               sent_at = CASE WHEN created_at < now() - make_interval(days => $3) THEN now() END \
             WHERE id = $1 RETURNING sent_at IS NOT NULL",
        )
        .bind(d.id)
        .bind(HELD_S as f64)
        .bind(HELD_DAYS)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        if dropped {
            tracing::warn!(
                project = %d.project_id,
                context = %d.context,
                sha = %d.sha,
                "ci status: dropped, the repository under the name was another one for too long"
            );
        }
        Ok(())
    }

    async fn send(&self, d: &Due) -> std::result::Result<(), Unsent> {
        let row: Option<(Uuid, String, Option<String>, Uuid, String)> = sqlx::query_as(
            "SELECT p.workspace_id, p.repo_url, h.api_base_url, h.token_secret_id, h.kind \
               FROM dbt.projects p JOIN dbt.git_hosts h ON h.project_id = p.id WHERE p.id = $1",
        )
        .bind(d.project_id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|e| e.to_string())?;
        let Some((ws, repo_url, api, secret, _)) = row else {
            return Err("the project has no git host connection".into());
        };
        let repo = crate::githost::repo_slug(&repo_url).ok_or("no owner/name in the repo url")?;
        let token = match crate::projects::credential_from(&self.secrets, ws, secret).await? {
            Some(crate::git::GitCredential::Basic { password, .. }) => password,
            _ => return Err("the git host token cannot be read".into()),
        };
        let target = self.target_url(d).await;
        let host = self.hosts.open(api.as_deref(), &token);
        let changes = ChangeRepo::new(self.db.clone());
        crate::repo_write::may_write(&changes, &self.audit, ws, d.project_id, &*host, &repo)
            .await
            .map_err(|e| match e {
                NoWrite::OtherRepository(_) => Unsent::Held,
                NoWrite::Host(e) => Unsent::Failed(format!("{e:?}")),
                NoWrite::Failed(e) => Unsent::Failed(e.to_string()),
            })?;
        host.set_status(
            &repo,
            &d.sha,
            &d.context,
            state_of(&d.state),
            &d.description,
            target.as_deref(),
        )
        .await
        .map_err(|e| Unsent::Failed(format!("{e:?}")))
    }

    async fn done(&self, d: &Due) -> Result<()> {
        sqlx::query("UPDATE dbt.git_status_outbox SET sent_at = now(), attempts = attempts + 1 WHERE id = $1")
            .bind(d.id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        if let Some(run) = d.run_id {
            sqlx::query(
                "UPDATE dbt.ci_runs SET status_publish = 'ok' WHERE id = $1 AND status_publish <> 'failed'",
            )
            .bind(run)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        }
        sqlx::query("UPDATE dbt.git_hosts SET status_publish = 'ok' WHERE project_id = $1")
            .bind(d.project_id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn failed(&self, d: &Due, why: &str) -> Result<()> {
        let attempts = d.attempts + 1;
        tracing::warn!(error = %why, attempts, context = %d.context, "ci status: send failed");
        sqlx::query(
            "UPDATE dbt.git_status_outbox SET attempts = $2, \
               next_at = now() + make_interval(secs => $3) WHERE id = $1",
        )
        .bind(d.id)
        .bind(attempts)
        .bind(backoff_s(attempts) as f64)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        if attempts >= MAX_ATTEMPTS {
            if let Some(run) = d.run_id {
                sqlx::query("UPDATE dbt.ci_runs SET status_publish = 'failed' WHERE id = $1")
                    .bind(run)
                    .execute(&self.db.pool)
                    .await
                    .map_err(internal)?;
            }
            sqlx::query(
                "UPDATE dbt.git_hosts SET status_publish = 'failing' WHERE project_id = $1",
            )
            .bind(d.project_id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        }
        Ok(())
    }

    /// Test and operator helper: the rows still unsent for a commit.
    pub async fn pending(&self, project: Uuid) -> Result<i64> {
        sqlx::query_scalar(
            "SELECT count(*) FROM dbt.git_status_outbox WHERE project_id = $1 AND sent_at IS NULL",
        )
        .bind(project)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_s(1), 10);
        assert_eq!(backoff_s(3), 40);
        assert_eq!(backoff_s(9), 900);
        assert_eq!(backoff_s(50), 900);
    }
}
