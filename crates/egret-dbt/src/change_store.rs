//! Persistence of the P4.2 tables (`dbt.git_hosts`, change requests, CI). Every query is scoped to
//! a project that belongs to the caller's workspace: the workspace id is part of the statement, so
//! a project id from another workspace finds nothing.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_metastore::Db;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone)]
pub struct ChangeRepo {
    pub(crate) db: Db,
}

pub(crate) fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

#[derive(Debug, Clone, FromRow)]
pub struct GitHostRow {
    pub project_id: Uuid,
    pub kind: String,
    pub api_base_url: Option<String>,
    pub token_secret_id: Uuid,
    pub webhook_secret_id: Option<Uuid>,
    pub webhook_secret_prev_id: Option<Uuid>,
    pub prev_expires_at: Option<DateTime<Utc>>,
    pub last_delivery_at: Option<DateTime<Utc>>,
    pub last_delivery_status: Option<String>,
    pub status_publish: String,
    pub token_ok: Option<bool>,
    pub token_scopes: Vec<String>,
    pub token_checked_at: Option<DateTime<Utc>>,
    pub repo_mismatch_at: Option<DateTime<Utc>>,
}

const COLS: &str = "h.project_id, h.kind, h.api_base_url, h.token_secret_id, h.webhook_secret_id, \
    h.webhook_secret_prev_id, h.prev_expires_at, h.last_delivery_at, h.last_delivery_status, \
    h.status_publish, h.token_ok, h.token_scopes, h.token_checked_at, h.repo_mismatch_at";

/// The conflict of a second open change request for one branch.
pub(crate) const BRANCH_TAKEN: &str = "an open pull request exists for this branch";

/// Why nothing is written while the repository under the stored name is not the held one.
pub(crate) const REPOSITORY_CHANGED: &str = "The repository under this name is not the one this \
    project is connected to: it was deleted and made again, or another repository took the name. \
    Nothing is written from it or to it. Create a new dbt project for this repository.";

/// The same for a project without pull requests, which connecting again repairs.
const REPOSITORY_CHANGED_EMPTY: &str = "The repository under this name is not the one this \
    project is connected to: it was deleted and made again, or another repository took the name. \
    Nothing is written from it or to it. Connect the Git host again to use this repository.";

/// The API host a connection talks to, as `host[:port]`; unset is github.com's.
fn api_host(api_base_url: Option<&str>) -> String {
    let Some(url) = api_base_url else {
        return "api.github.com".into();
    };
    let Ok(parsed) = url::Url::parse(url) else {
        return url.to_ascii_lowercase();
    };
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}

impl ChangeRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn git_host(&self, ws: Uuid, project: Uuid) -> Result<Option<GitHostRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLS} FROM dbt.git_hosts h JOIN dbt.projects p ON p.id = h.project_id \
             WHERE p.workspace_id = $1 AND h.project_id = $2"
        )))
        .bind(ws)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether the host's id of the project's repository is still unknown.
    pub async fn lacks_repository_id(&self, project: Uuid) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.projects WHERE id = $1 AND host_repo_id IS NULL)",
        )
        .bind(project)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether `seen` is another repository than the one the project holds. Not learned yet is
    /// not another one.
    pub(crate) async fn is_other_repository(
        &self,
        ws: Uuid,
        project: Uuid,
        seen: i64,
    ) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.projects \
             WHERE id = $1 AND workspace_id = $2 AND host_repo_id <> $3)",
        )
        .bind(project)
        .bind(ws)
        .bind(seen)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Marks the connection as answering for another repository. `true` only for the call that
    /// set the mark, so concurrent deliveries and passes record it once.
    pub(crate) async fn mark_other_repository(
        &self,
        ws: Uuid,
        project: Uuid,
        seen: i64,
    ) -> Result<bool> {
        let done = sqlx::query(
            "UPDATE dbt.git_hosts h SET repo_mismatch_at = now() FROM dbt.projects p \
             WHERE p.id = h.project_id AND p.id = $1 AND p.workspace_id = $2 \
               AND p.host_repo_id <> $3 AND h.repo_mismatch_at IS NULL",
        )
        .bind(project)
        .bind(ws)
        .bind(seen)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(done.rows_affected() == 1)
    }

    pub(crate) async fn is_marked(&self, ws: Uuid, project: Uuid) -> Result<bool> {
        Ok(self
            .git_host(ws, project)
            .await?
            .is_some_and(|h| h.repo_mismatch_at.is_some()))
    }

    /// Removes the mark once the held repository answers under the name again.
    pub(crate) async fn clear_other_repository(
        &self,
        ws: Uuid,
        project: Uuid,
        seen: i64,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.git_hosts h SET repo_mismatch_at = NULL FROM dbt.projects p \
             WHERE p.id = h.project_id AND p.id = $1 AND p.workspace_id = $2 \
               AND p.host_repo_id = $3 AND h.repo_mismatch_at IS NOT NULL",
        )
        .bind(project)
        .bind(ws)
        .bind(seen)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// The sentence for a marked connection: a project without pull requests has another way out.
    pub(crate) async fn repository_changed(&self, ws: Uuid, project: Uuid) -> Result<&'static str> {
        let has_pull_requests: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.change_requests c \
             JOIN dbt.projects p ON p.id = c.project_id \
             WHERE p.id = $1 AND p.workspace_id = $2)",
        )
        .bind(project)
        .bind(ws)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(if has_pull_requests {
            REPOSITORY_CHANGED
        } else {
            REPOSITORY_CHANGED_EMPTY
        })
    }

    /// Keeps the id, unless one is kept already or the project moved since it was read.
    pub async fn set_repository_id(&self, project: Uuid, repo_url: &str, id: i64) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.projects SET host_repo_id = $3 \
             WHERE id = $1 AND repo_url = $2 AND host_repo_id IS NULL",
        )
        .bind(project)
        .bind(repo_url)
        .bind(id)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Stores the connection (the webhook secret ids survive a reconnect). `None`: refused, as
    /// the project has change requests from another API host.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_git_host(
        &self,
        ws: Uuid,
        project: Uuid,
        by: Uuid,
        api_base_url: Option<&str>,
        token_secret_id: Uuid,
        scopes: &[String],
        repo_url: &str,
        repository_id: Option<i64>,
    ) -> Result<Option<GitHostRow>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        // The lock `apply_pr` shares while it writes a change request.
        let held: Option<Option<String>> = sqlx::query_scalar(
            "SELECT pr_api_host FROM dbt.projects WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(ws)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let held = held.ok_or_else(|| Error::NotFound("dbt project".into()))?;
        let used: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.change_requests WHERE project_id = $1)",
        )
        .bind(project)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let next = api_host(api_base_url);
        if used {
            let held = match held {
                Some(h) => Some(h),
                None => sqlx::query_scalar::<_, Option<String>>(
                    "SELECT api_base_url FROM dbt.git_hosts WHERE project_id = $1",
                )
                .bind(project)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal)?
                .map(|url| api_host(url.as_deref())),
            };
            if held.is_some_and(|h| h != next) {
                return Ok(None);
            }
        }
        // With change requests the id they belong to stays; without, it is the one just read.
        sqlx::query(
            "UPDATE dbt.projects SET pr_api_host = $2, \
                    host_repo_id = CASE \
                        WHEN repo_url <> $3 THEN host_repo_id \
                        WHEN $5 THEN COALESCE(host_repo_id, $4) \
                        ELSE $4 END \
             WHERE id = $1",
        )
        .bind(project)
        .bind(&next)
        .bind(repo_url)
        .bind(repository_id)
        .bind(used)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        let row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO dbt.git_hosts AS h (project_id, kind, api_base_url, token_secret_id, \
                 token_ok, token_scopes, token_checked_at, created_by) \
             SELECT p.id, 'github', $3, $4, true, $5, now(), $6 \
               FROM dbt.projects p WHERE p.workspace_id = $1 AND p.id = $2 \
             ON CONFLICT (project_id) DO UPDATE SET api_base_url = EXCLUDED.api_base_url, \
                 token_secret_id = EXCLUDED.token_secret_id, token_ok = true, \
                 token_scopes = EXCLUDED.token_scopes, token_checked_at = now(), updated_at = now(), \
                 repo_mismatch_at = CASE WHEN (SELECT host_repo_id FROM dbt.projects \
                     WHERE id = h.project_id) IS NOT DISTINCT FROM $7 THEN NULL \
                     ELSE h.repo_mismatch_at END \
             RETURNING {COLS}"
        )))
        .bind(ws)
        .bind(project)
        .bind(api_base_url)
        .bind(token_secret_id)
        .bind(scopes)
        .bind(by)
        .bind(repository_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Some(row))
    }

    /// Removes the connection; open change requests stay and stop syncing. Returns the secret ids
    /// the connection held, so the caller can delete the webhook secrets.
    pub async fn delete_git_host(&self, ws: Uuid, project: Uuid) -> Result<Option<GitHostRow>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let row: Option<GitHostRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "DELETE FROM dbt.git_hosts h USING dbt.projects p \
             WHERE p.id = h.project_id AND p.workspace_id = $1 AND h.project_id = $2 \
             RETURNING {COLS}"
        )))
        .bind(ws)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        if row.is_some() {
            sqlx::query(
                "UPDATE dbt.change_requests SET sync_state = 'disconnected', updated_at = now() \
                 WHERE project_id = $1 AND status = 'open'",
            )
            .bind(project)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(row)
    }

    /// Makes `new` the current webhook secret; the one before stays valid for `overlap`.
    /// Returns the secret that fell out of the overlap window (to delete), if any.
    pub async fn rotate_webhook_secret(
        &self,
        ws: Uuid,
        project: Uuid,
        new: Uuid,
        overlap: chrono::Duration,
    ) -> Result<Option<Uuid>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let cur: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            "SELECT h.webhook_secret_id, h.webhook_secret_prev_id FROM dbt.git_hosts h \
             JOIN dbt.projects p ON p.id = h.project_id \
             WHERE p.workspace_id = $1 AND h.project_id = $2 FOR UPDATE OF h",
        )
        .bind(ws)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some((current, dropped)) = cur else {
            return Err(Error::NotFound("git host".into()));
        };
        sqlx::query(
            "UPDATE dbt.git_hosts SET webhook_secret_id = $2, webhook_secret_prev_id = $3, \
                 prev_expires_at = CASE WHEN $3::uuid IS NULL THEN NULL ELSE now() + $4 END, \
                 updated_at = now() WHERE project_id = $1",
        )
        .bind(project)
        .bind(new)
        .bind(current)
        .bind(overlap)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(dropped)
    }
}

// ── Change requests ─────────────────────────────────────────────────────────

use crate::githost::{PrInfo, PrState as HostPrState};
use crate::planning::errors::StoreError as PlanStoreError;
use crate::planning::links::{Heard, PrSeen, PrState};

fn plan_error(e: PlanStoreError) -> Error {
    match e {
        PlanStoreError::Core(e) => e,
        PlanStoreError::Db(e) => Error::Internal(e.into()),
        PlanStoreError::NotFound => Error::NotFound("planning issue".into()),
        PlanStoreError::Plan(p) => {
            Error::Internal(anyhow::anyhow!("{}: {}", p.code(), p.message()))
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct CrRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub number: i32,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub draft: bool,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub host_url: String,
    pub mergeable: Option<bool>,
    pub author_login: String,
    pub author_user_id: Option<Uuid>,
    pub author_name: Option<String>,
    pub merged_sha: Option<String>,
    pub merged_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub closed_by: Option<Uuid>,
    pub closed_by_name: Option<String>,
    pub schema_name: Option<String>,
    pub schema_state: String,
    pub sync_state: String,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub ci_status: Option<String>,
    pub ci_id: Option<Uuid>,
    pub ci_head: Option<String>,
    pub ci_finished: Option<DateTime<Utc>>,
    pub release_ids: Vec<Uuid>,
    pub design_id: Option<Uuid>,
    pub design_name: Option<String>,
    pub design_title: Option<String>,
    pub design_state: Option<String>,
    pub design_approved_revision: Option<i32>,
    pub design_approved_by: Option<Uuid>,
    pub design_approved_by_name: Option<String>,
    pub design_approved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct EventRow {
    pub id: Uuid,
    pub kind: String,
    pub actor: Option<Uuid>,
    pub actor_name: Option<String>,
    pub data: serde_json::Value,
    pub at: DateTime<Utc>,
}

const CR_SELECT: &str = "SELECT cr.id, cr.project_id, cr.number, cr.title, cr.description, \
    cr.status, cr.draft, cr.head_branch, cr.base_branch, cr.head_sha, cr.base_sha, cr.host_url, \
    cr.mergeable, cr.author_login, cr.author_user_id, \
    COALESCE(CASE WHEN btrim(au.name) = '' OR au.name LIKE '%@%' THEN NULL ELSE btrim(au.name) END, NULLIF(cr.author_login, ''), 'Unknown user') AS author_name, cr.merged_sha, cr.merged_at, \
    cr.closed_at, cr.closed_by, COALESCE(CASE WHEN btrim(cu.name) = '' OR cu.name LIKE '%@%' THEN NULL ELSE btrim(cu.name) END, 'Unknown user') AS closed_by_name, \
    cr.schema_name, cr.schema_state, cr.sync_state, cr.last_synced_at, cr.created_at, \
    cr.updated_at, ci.status AS ci_status, ci.id AS ci_id, ci.head_sha AS ci_head, \
    ci.finished_at AS ci_finished, \
    ARRAY(SELECT r.id FROM dbt.releases r WHERE r.project_id = cr.project_id \
          AND cr.number = ANY(r.change_requests) ORDER BY r.created_at) AS release_ids, \
    cr.design_id, d.name AS design_name, d.title AS design_title, d.state AS design_state, \
    d.approved_revision AS design_approved_revision, d.approved_by AS design_approved_by, \
    COALESCE(CASE WHEN btrim(du.name) = '' OR du.name LIKE '%@%' THEN NULL ELSE btrim(du.name) END, 'Unknown user') AS design_approved_by_name, \
    d.approved_at AS design_approved_at \
    FROM dbt.change_requests cr JOIN dbt.projects p ON p.id = cr.project_id \
    LEFT JOIN dbt.designs d ON d.id = cr.design_id AND d.project_id = cr.project_id \
    LEFT JOIN users du ON du.id = d.approved_by \
    LEFT JOIN users au ON au.id = cr.author_user_id \
    LEFT JOIN users cu ON cu.id = cr.closed_by \
    LEFT JOIN LATERAL (SELECT r.id, r.status, r.head_sha, r.finished_at FROM dbt.ci_runs r \
        WHERE r.cr_id = cr.id AND r.head_sha = cr.head_sha \
        ORDER BY r.queued_at DESC, r.id DESC LIMIT 1) ci ON true";

fn status_of(p: &PrInfo) -> &'static str {
    match (p.state, p.merged) {
        (HostPrState::Open, _) => "open",
        (HostPrState::Closed, true) => "merged",
        (HostPrState::Closed, false) => "closed",
    }
}

/// The stored row of a change request as `apply_pr` reads it under its lock, with the fields the
/// planning hook compares (status, description and base branch).
#[derive(Debug, sqlx::FromRow)]
struct PrCur {
    id: Uuid,
    status: String,
    title: String,
    description: Option<String>,
    draft: bool,
    head_sha: String,
    base_branch: String,
    merged_sha: Option<String>,
}

/// What applying a pull request to its change request did.
#[derive(Debug, Clone)]
pub struct Applied {
    pub id: Uuid,
    pub created: bool,
    pub kinds: Vec<&'static str>,
}

/// A page cursor is `<updated_at micros>_<id>`.
pub fn encode_cursor(at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}_{id}", at.timestamp_micros())
}

pub(crate) fn decode_cursor(c: &str) -> Result<(DateTime<Utc>, Uuid)> {
    let bad = || Error::InvalidInput("cursor is not valid".into());
    let (t, id) = c.split_once('_').ok_or_else(bad)?;
    let at = DateTime::from_timestamp_micros(t.parse().map_err(|_| bad())?).ok_or_else(bad)?;
    Ok((at, id.parse().map_err(|_| bad())?))
}

/// Filters of the change request list; every field is optional and they combine with AND.
#[derive(Default, Clone, Copy)]
pub struct CrFilter<'a> {
    pub status: Option<&'a str>,
    /// The head branch.
    pub branch: Option<&'a str>,
    /// Only change requests opened by this user.
    pub author: Option<Uuid>,
}

impl ChangeRepo {
    pub async fn list_crs(
        &self,
        ws: Uuid,
        project: Uuid,
        filter: &CrFilter<'_>,
        limit: i64,
        cursor: Option<&str>,
    ) -> Result<Vec<CrRow>> {
        let (at, id) = match cursor {
            Some(c) => {
                let (a, i) = decode_cursor(c)?;
                (Some(a), Some(i))
            }
            None => (None, None),
        };
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{CR_SELECT} WHERE p.workspace_id = $1 AND cr.project_id = $2 \
             AND ($3::text IS NULL OR cr.status = $3) \
             AND ($4::timestamptz IS NULL OR (cr.updated_at, cr.id) < ($4, $5)) \
             AND ($7::text IS NULL OR cr.head_branch = $7) \
             AND ($8::uuid IS NULL OR cr.author_user_id = $8) \
             ORDER BY cr.updated_at DESC, cr.id DESC LIMIT $6"
        )))
        .bind(ws)
        .bind(project)
        .bind(filter.status)
        .bind(at)
        .bind(id)
        .bind(limit)
        .bind(filter.branch)
        .bind(filter.author)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn get_cr(&self, ws: Uuid, project: Uuid, number: i32) -> Result<Option<CrRow>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{CR_SELECT} WHERE p.workspace_id = $1 AND cr.project_id = $2 AND cr.number = $3"
        )))
        .bind(ws)
        .bind(project)
        .bind(number)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// An open change request from the same head to the same base, if any.
    pub async fn open_for_head(
        &self,
        project: Uuid,
        head: &str,
        base: &str,
    ) -> Result<Option<i32>> {
        sqlx::query_scalar(
            "SELECT number FROM dbt.change_requests \
             WHERE project_id = $1 AND head_branch = $2 AND base_branch = $3 AND status = 'open'",
        )
        .bind(project)
        .bind(head)
        .bind(base)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Writes the host's view of a pull request into the project's change request, creating it
    /// when new, and records one timeline event per thing that changed. `actor` is the egret user
    /// who caused it (`None` for the host, the webhook or the reconcile pass). `heard` says how
    /// the merge was heard, and `merged_by` names the person who merged it in Egret, if any.
    /// The planning hook runs in this transaction, right before the commit; an error of the hook
    /// fails the whole write. `asked` is the `owner/name` the pull request was read from: a
    /// change request is not created once the project points at another repository.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_pr(
        &self,
        ws: Uuid,
        project: Uuid,
        asked: &str,
        pr: &PrInfo,
        author_user: Option<Uuid>,
        actor: Option<Uuid>,
        heard: Heard,
        merged_by: Option<Uuid>,
    ) -> Result<Applied> {
        match self
            .apply_pr_once(ws, project, asked, pr, author_user, actor, heard, merged_by)
            .await
        {
            Err(Error::Conflict(msg)) if msg == BRANCH_TAKEN => {
                // Two first sights at once: the other transaction inserted the row. Run once
                // more against it so a merge delivery still closes the linked issues.
                self.apply_pr_once(ws, project, asked, pr, author_user, actor, heard, merged_by)
                    .await
            }
            other => other,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_pr_once(
        &self,
        ws: Uuid,
        project: Uuid,
        asked: &str,
        pr: &PrInfo,
        author_user: Option<Uuid>,
        actor: Option<Uuid>,
        heard: Heard,
        merged_by: Option<Uuid>,
    ) -> Result<Applied> {
        let pr = &PrInfo {
            title: crate::planning::rules::without_controls(&pr.title),
            ..pr.clone()
        };
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let held: Option<(String, String, Option<i64>)> = sqlx::query_as(
            "SELECT default_branch, repo_url, host_repo_id FROM dbt.projects \
             WHERE id = $1 AND workspace_id = $2 FOR SHARE",
        )
        .bind(project)
        .bind(ws)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some((default_branch, repo_url, repo_id)) = held else {
            return Err(Error::NotFound("dbt project".into()));
        };
        match (repo_id, pr.base_repo_id) {
            (Some(held), Some(seen)) if held != seen => {
                return Err(Error::Conflict(REPOSITORY_CHANGED.into()));
            }
            (Some(_), Some(_)) => {
                sqlx::query(
                    "UPDATE dbt.git_hosts SET repo_mismatch_at = NULL \
                     WHERE project_id = $1 AND repo_mismatch_at IS NOT NULL",
                )
                .bind(project)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            }
            _ => {}
        }
        let status = status_of(pr);
        let cur: Option<PrCur> = sqlx::query_as(
            "SELECT id, status, title, description, draft, head_sha, base_branch, merged_sha \
             FROM dbt.change_requests WHERE project_id = $1 AND number = $2 FOR UPDATE",
        )
        .bind(project)
        .bind(pr.number)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let is_new = cur.is_none();
        let changed = cur
            .as_ref()
            .is_some_and(|old| old.description != pr.body || old.base_branch != pr.base_branch);
        let old_state = cur.as_ref().map(|old| PrState {
            status: old.status.clone(),
            body: old.description.clone(),
            base: old.base_branch.clone(),
        });
        let mut effective_status = status.to_string();
        let mut kinds: Vec<&'static str> = Vec::new();
        let mut stale_from: Option<String> = None;
        let mut events: Vec<(&'static str, serde_json::Value)> = Vec::new();
        // What the row knew of a merge before this write: (merged, has the merge commit).
        let was_merged = cur
            .as_ref()
            .map(|old| (old.status == "merged", old.merged_sha.is_some()));
        let (id, created) = match cur {
            None => {
                if !crate::githost::repo_slug(&repo_url)
                    .is_some_and(|now| now.eq_ignore_ascii_case(asked))
                {
                    return Err(Error::Conflict(
                        "the project moved to another repository".into(),
                    ));
                }
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO dbt.change_requests (project_id, number, title, description, \
                       status, draft, head_branch, base_branch, head_sha, base_sha, host_url, \
                       mergeable, author_login, author_user_id, merged_sha, \
                       merged_at, closed_at, last_synced_at, created_by) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15, \
                       CASE WHEN $5 = 'merged' THEN now() END, \
                       CASE WHEN $5 <> 'open' THEN now() END, now(), $14) RETURNING id",
                )
                .bind(project)
                .bind(pr.number)
                .bind(&pr.title)
                .bind(&pr.body)
                .bind(status)
                .bind(pr.draft)
                .bind(&pr.head_branch)
                .bind(&pr.base_branch)
                .bind(&pr.head_sha)
                .bind(&pr.base_sha)
                .bind(&pr.url)
                .bind(pr.mergeable)
                .bind(&pr.author_login)
                .bind(author_user)
                .bind(&pr.merged_sha)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| match e {
                    sqlx::Error::Database(d) if d.is_unique_violation() => {
                        Error::Conflict(BRANCH_TAKEN.into())
                    }
                    e => internal(e),
                })?;
                kinds.push("opened");
                events.push(("opened", serde_json::json!({"sha": pr.head_sha})));
                (id, true)
            }
            Some(PrCur {
                id,
                status: old_status,
                title: old_title,
                description: old_body,
                draft: old_draft,
                head_sha: old_sha,
                ..
            }) => {
                if old_title != pr.title || old_body != pr.body {
                    kinds.push("edited");
                    events.push(("edited", serde_json::json!({})));
                }
                if old_draft != pr.draft {
                    kinds.push("draft_changed");
                    events.push(("draft_changed", serde_json::json!({"draft": pr.draft})));
                }
                if old_sha != pr.head_sha {
                    stale_from = Some(old_sha.clone());
                    kinds.push("head_updated");
                    events.push((
                        "head_updated",
                        serde_json::json!({"from": old_sha, "to": pr.head_sha}),
                    ));
                }
                if old_status != status {
                    let k = match (old_status.as_str(), status) {
                        (_, "merged") => "merged",
                        (_, "closed") => "closed",
                        _ => "reopened",
                    };
                    kinds.push(k);
                    events.push((k, serde_json::json!({"sha": pr.merged_sha})));
                }
                // A merged change request never goes back to open or closed.
                let status = if old_status == "merged" {
                    "merged"
                } else {
                    status
                };
                effective_status = status.to_string();
                sqlx::query(
                    "UPDATE dbt.change_requests SET title = $2, description = $3, status = $4, \
                       draft = $5, head_branch = $6, base_branch = $7, head_sha = $8, base_sha = $9, \
                       host_url = $10, mergeable = $11, \
                       merged_sha = COALESCE($12, merged_sha), \
                       merged_at = CASE WHEN $4 = 'merged' THEN COALESCE(merged_at, now()) END, \
                       closed_at = CASE WHEN $4 = 'closed' THEN COALESCE(closed_at, now()) \
                                        WHEN $4 = 'open' THEN NULL ELSE closed_at END, \
                       closed_by = CASE WHEN $4 = 'open' THEN NULL ELSE closed_by END, \
                       sync_state = 'ok', last_synced_at = now(), \
                       updated_at = CASE WHEN $13 THEN now() ELSE updated_at END \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(&pr.title)
                .bind(&pr.body)
                .bind(status)
                .bind(pr.draft)
                .bind(&pr.head_branch)
                .bind(&pr.base_branch)
                .bind(&pr.head_sha)
                .bind(&pr.base_sha)
                .bind(&pr.url)
                .bind(pr.mergeable)
                .bind(&pr.merged_sha)
                .bind(!kinds.is_empty())
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
                (id, false)
            }
        };
        for (kind, data) in events {
            sqlx::query(
                "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(project)
            .bind(id)
            .bind(kind)
            // The host does not say who merged: only a merge made in Egret names a person.
            .bind(if kind == "merged" { merged_by } else { actor })
            .bind(data)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        // A new head: the reviews of the old one stay in the history and stop counting.
        if stale_from.is_some() {
            crate::review_store::mark_stale(&mut tx, project, id, &pr.head_sha, actor).await?;
        }
        // A merge heard now, perhaps after a release that already contains it.
        let newly_merged = effective_status == "merged"
            && match was_merged {
                Some((true, had_commit)) => !had_commit && pr.merged_sha.is_some(),
                _ => true,
            };
        if newly_merged {
            crate::delivery::contents::merge_recorded(&mut tx, project, pr.merged_at)
                .await
                .map_err(internal)?;
        }
        crate::delivery::reverts::on_pull_request(
            &mut tx,
            &crate::delivery::reverts::RevertSeen {
                project,
                cr: id,
                number: pr.number,
                repo: &pr.base_repo,
                was_merged: was_merged.is_some_and(|(merged, _)| merged),
                merged: effective_status == "merged",
                is_new,
                base_is_default: pr.base_branch == default_branch,
                body: pr.body.as_deref(),
                changed,
            },
        )
        .await
        .map_err(internal)?;
        // The planning hook runs in this transaction: an error of the hook fails the whole
        // write, so the pull request never ends up merged in Egret with its effect lost.
        crate::planning::links::on_pull_request(
            &mut tx,
            &PrSeen {
                ws,
                project,
                cr: id,
                number: pr.number,
                head: &pr.head_branch,
                default_branch: &default_branch,
                old: old_state,
                new: PrState {
                    status: effective_status,
                    body: pr.body.clone(),
                    base: pr.base_branch.clone(),
                },
                heard,
                merged_by,
            },
        )
        .await
        .map_err(plan_error)?;
        tx.commit().await.map_err(internal)?;
        // A new change request or a new head starts CI when the project has it configured
        // (`ci_not_configured`, a closed change request or a run already queued for this head
        // are not errors here).
        if kinds
            .iter()
            .any(|k| matches!(*k, "opened" | "head_updated"))
            && pr.state == crate::githost::PrState::Open
        {
            let number: Option<i32> =
                sqlx::query_scalar("SELECT number FROM dbt.change_requests WHERE id = $1")
                    .bind(id)
                    .fetch_optional(&self.db.pool)
                    .await
                    .map_err(internal)?;
            if let Some(n) = number {
                let trigger = if created { "webhook" } else { "push" };
                match crate::ci_store::CiRepo::new(self.db.clone())
                    .enqueue(project, n, trigger, 14)
                    .await
                {
                    Ok(_) => {}
                    Err(e) => {
                        tracing::debug!(cr = n, error = ?e, "ci was not queued for the change request")
                    }
                }
            }
        }
        Ok(Applied { id, created, kinds })
    }

    /// Who closed it (set by the close route; the host does not tell us).
    pub async fn set_closed_by(&self, cr: Uuid, by: Uuid) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.change_requests SET closed_by = $2 WHERE id = $1 AND status = 'closed'",
        )
        .bind(cr)
        .bind(by)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    pub async fn set_sync_state(&self, project: Uuid, state: &str) -> Result<()> {
        sqlx::query(
            "UPDATE dbt.change_requests SET sync_state = $2 WHERE project_id = $1 \
             AND status = 'open' AND sync_state <> 'disconnected'",
        )
        .bind(project)
        .bind(state)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Newest first; `limit + 1` rows are read so the caller can tell whether there is a next page.
    pub async fn events(
        &self,
        ws: Uuid,
        cr: Uuid,
        limit: i64,
        cursor: Option<&str>,
        hide_issue_events: bool,
    ) -> Result<Vec<EventRow>> {
        let (at, id) = match cursor {
            Some(c) => {
                let (a, i) = decode_cursor(c)?;
                (Some(a), Some(i))
            }
            None => (None, None),
        };
        sqlx::query_as(
            "SELECT e.id, e.kind, e.actor, COALESCE(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN NULL ELSE btrim(u.name) END, 'Unknown user') AS actor_name, \
                    e.data, e.at \
             FROM dbt.change_request_events e JOIN dbt.projects p ON p.id = e.project_id \
             LEFT JOIN users u ON u.id = e.actor \
             WHERE p.workspace_id = $1 AND e.cr_id = $2 \
               AND ($3::timestamptz IS NULL OR (e.at, e.id) < ($3, $4)) \
               AND (NOT $5 OR e.kind NOT IN ('issue_linked', 'issue_unlinked')) \
             ORDER BY e.at DESC, e.id DESC LIMIT $6",
        )
        .bind(ws)
        .bind(cr)
        .bind(at)
        .bind(id)
        .bind(hide_issue_events)
        .bind(limit)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// One timeline row of a pull request of this workspace.
    pub async fn event(&self, ws: Uuid, cr: Uuid, id: Uuid) -> Result<Option<EventRow>> {
        sqlx::query_as(
            "SELECT e.id, e.kind, e.actor, COALESCE(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN NULL ELSE btrim(u.name) END, 'Unknown user') AS actor_name, \
                    e.data, e.at \
             FROM dbt.change_request_events e JOIN dbt.projects p ON p.id = e.project_id \
             LEFT JOIN users u ON u.id = e.actor \
             WHERE p.workspace_id = $1 AND e.cr_id = $2 AND e.id = $3",
        )
        .bind(ws)
        .bind(cr)
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Projects with a git host connection (for the reconcile pass), with their workspace.
    pub async fn connected_projects(&self) -> Result<Vec<(Uuid, Uuid)>> {
        sqlx::query_as(
            "SELECT p.workspace_id, h.project_id FROM dbt.git_hosts h \
             JOIN dbt.projects p ON p.id = h.project_id",
        )
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Numbers of the open change requests of a project.
    pub async fn open_numbers(&self, project: Uuid) -> Result<Vec<i32>> {
        sqlx::query_scalar(
            "SELECT number FROM dbt.change_requests WHERE project_id = $1 AND status = 'open'",
        )
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }
}

// ── Webhook deliveries ──────────────────────────────────────────────────────

/// The key material of a project's webhook, as the public route needs it.
pub struct HookKeys {
    pub workspace_id: Uuid,
    pub current: Option<Uuid>,
    /// Still inside its overlap window.
    pub previous: Option<Uuid>,
}

impl ChangeRepo {
    /// The project's webhook secrets if the project belongs to workspace `slug` and has a git
    /// host; `None` otherwise (the route answers one 404 for all of those).
    pub async fn hook_keys(&self, slug: &str, project: Uuid) -> Result<Option<HookKeys>> {
        type Row = (Uuid, Option<Uuid>, Option<Uuid>, Option<DateTime<Utc>>);
        let row: Option<Row> = sqlx::query_as(
            "SELECT p.workspace_id, h.webhook_secret_id, h.webhook_secret_prev_id, \
                        h.prev_expires_at \
                 FROM dbt.git_hosts h JOIN dbt.projects p ON p.id = h.project_id \
                 JOIN workspaces w ON w.id = p.workspace_id \
                 WHERE w.slug = $1 AND h.project_id = $2",
        )
        .bind(slug)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(row.map(|(workspace_id, current, prev, exp)| HookKeys {
            workspace_id,
            current,
            previous: prev.filter(|_| exp.is_some_and(|e| e > Utc::now())),
        }))
    }

    /// Claims a delivery id; `false` when it was handled before (a redelivery).
    pub async fn claim_delivery(&self, project: Uuid, delivery: &str, event: &str) -> Result<bool> {
        let r = sqlx::query(
            "INSERT INTO dbt.webhook_deliveries (project_id, delivery_id, event, outcome) \
             VALUES ($1, $2, $3, 'accepted') ON CONFLICT DO NOTHING",
        )
        .bind(project)
        .bind(delivery)
        .bind(event)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.rows_affected() == 1)
    }

    /// Records how a claimed delivery ended, on the delivery and on the connection.
    pub async fn finish_delivery(
        &self,
        project: Uuid,
        delivery: &str,
        outcome: &str,
    ) -> Result<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.webhook_deliveries SET outcome = $3 WHERE project_id = $1 AND delivery_id = $2",
        )
        .bind(project)
        .bind(delivery)
        .bind(outcome)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.git_hosts SET last_delivery_at = now(), last_delivery_status = $2 \
             WHERE project_id = $1",
        )
        .bind(project)
        .bind(outcome)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Gives a claim back after a failure, so the host's retry is handled.
    pub async fn release_delivery(&self, project: Uuid, delivery: &str) -> Result<()> {
        sqlx::query(
            "DELETE FROM dbt.webhook_deliveries WHERE project_id = $1 AND delivery_id = $2",
        )
        .bind(project)
        .bind(delivery)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Forgets deliveries older than 14 days.
    pub async fn purge_deliveries(&self) -> Result<u64> {
        let r = sqlx::query(
            "DELETE FROM dbt.webhook_deliveries WHERE received_at < now() - interval '14 days'",
        )
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(r.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::{REPOSITORY_CHANGED, REPOSITORY_CHANGED_EMPTY};

    /// The Git connection tab offers "Connect again" by a phrase of the server's sentence.
    #[test]
    fn the_connection_tab_and_the_server_share_the_connect_again_phrase() {
        const PHRASE: &str = "Connect the Git host again";
        let tab = include_str!("../../../frontend/src/routes/dbt/deploy/GitConnectionTab.tsx");
        assert!(tab.contains(&format!("includes(\"{PHRASE}\")")), "the tab");
        assert!(REPOSITORY_CHANGED_EMPTY.contains(PHRASE), "empty project");
        assert!(
            !REPOSITORY_CHANGED.contains(PHRASE),
            "project with pull requests"
        );
    }
}
