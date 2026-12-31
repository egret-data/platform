//! The database side of the notice mail (slice A10 T6). The sending is in `egret-bin`.
//!
//! A notice is mailed in three steps, and no lock is held while the mail is on its way, so a
//! write that takes a mention out of a text never waits for a mail server:
//!
//! 1. [`inspect`]: is it still worth a mail, and may the person still see what it is about?
//! 2. [`claim`], a short transaction: one mailer marks the notice as its own.
//! 3. [`settle`], a short transaction: only the mailer that still holds the claim writes.
//!
//! A claim older than [`STALE_AFTER_SECS`] is abandoned and taken again, so a process that dies
//! mails twice at worst and never loses a notice.

use std::sync::Arc;

use egret_core::authz::Pdp;
use egret_core::ids::WorkspaceId;
use egret_metastore::Db;
use egret_workspace::context::ContextError;
use egret_workspace::workspaces::WorkspaceRepo;
use uuid::Uuid;

use crate::{DBT_CR_READ, DBT_PLAN_READ, DBT_READ, DBT_REVIEW};

/// Nothing is mailed before the notice is this old.
pub const HOLD_SECS: i32 = 60;
/// A claim this old is abandoned. Well above the time one attempt may take.
pub const STALE_AFTER_SECS: i32 = 300;
/// One mail per person and issue or pull request in this long.
pub const WINDOW_SECS: i32 = 600;
/// How long a failed send or lookup waits.
pub const RETRY_SECS: i32 = 120;
/// Failed sends after which a notice is given up.
pub const MAX_TRIES: i32 = 3;

/// SQL: the notice is due and nobody is sending it.
const OPEN: &str = "n.mail_state = 'due' AND (n.mail_claim IS NULL \
     OR n.mail_claimed_at <= now() - make_interval(secs => 300))";

/// What the mail says, apart from the link's origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    pub to: String,
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub user_id: Uuid,
    /// The issue or pull request.
    pub target: Uuid,
    pub reason: String,
    pub actor_name: Option<String>,
    /// `EG-9`, or `owner/name#7`.
    pub key: String,
    /// Path of the page in the web app.
    pub path: String,
}

#[derive(Debug)]
pub enum Look {
    Send(Letter),
    /// Never to be mailed.
    Skip,
    /// Somebody could not be asked: neither yes nor no.
    Later,
    /// Not there, not due, or somebody else is sending it.
    Gone,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Claim {
    /// The mail is this mailer's to send.
    Mine,
    /// Another notice of this person and item is being sent: this one stays due.
    Busy,
    /// Mailed about this item within the window: marked skipped.
    Window,
    Gone,
}

/// Removes notices 90 days after they were read and 180 days after they were made, and mail
/// records after a day.
pub async fn prune(db: &Db) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "DELETE FROM dbt.plan_notices WHERE read_at < now() - interval '90 days' \
            OR created_at < now() - interval '180 days'",
    )
    .execute(&db.pool)
    .await?;
    sqlx::query("DELETE FROM dbt.plan_notice_mails WHERE sent_at < now() - interval '1 day'")
        .execute(&db.pool)
        .await?;
    Ok(done.rows_affected())
}

/// SQL: [`OPEN`], held long enough (`$1` seconds) and not waiting for a retry.
fn ready() -> String {
    format!(
        "{OPEN} AND n.created_at <= now() - make_interval(secs => $1) \
         AND (n.mail_retry_at IS NULL OR n.mail_retry_at <= now())"
    )
}

/// The workspaces with a notice that is due now, the longest waiting first.
pub async fn due_workspaces(db: &Db) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT n.workspace_id FROM dbt.plan_notices n WHERE {} \
          GROUP BY n.workspace_id ORDER BY min(n.created_at), n.workspace_id",
        ready()
    )))
    .bind(f64::from(HOLD_SECS))
    .fetch_all(&db.pool)
    .await
}

/// The oldest notices of one workspace that are due now.
pub async fn due(db: &Db, workspace: Uuid, limit: i64) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT n.id FROM dbt.plan_notices n WHERE {} AND n.workspace_id = $3 \
          ORDER BY n.created_at, n.id LIMIT $2",
        ready()
    )))
    .bind(f64::from(HOLD_SECS))
    .bind(limit)
    .bind(workspace)
    .fetch_all(&db.pool)
    .await
}

#[derive(sqlx::FromRow)]
struct Row {
    workspace_id: Uuid,
    workspace_name: String,
    workspace_slug: String,
    workspace_active: bool,
    user_id: Uuid,
    email: Option<String>,
    person: bool,
    actor_name: Option<String>,
    reason: String,
    read: bool,
    issue_id: Option<Uuid>,
    issue_number: Option<i32>,
    cr_id: Option<Uuid>,
    project_id: Option<Uuid>,
    cr_number: Option<i32>,
    repo_url: Option<String>,
    /// For a review request: the pull request is closed, or the person has said something
    /// about its head.
    answered: bool,
}

pub async fn inspect(db: &Db, pdp: &Arc<dyn Pdp>, id: Uuid) -> Look {
    let row: Result<Option<Row>, sqlx::Error> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT n.workspace_id, w.name AS workspace_name, w.slug AS workspace_slug, \
                w.status = 'active' AS workspace_active, n.user_id, u.email::text AS email, \
                u.status = 'active' AND NOT EXISTS \
                    (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id) AS person, \
                a.name AS actor_name, n.reason, n.read_at IS NOT NULL AS read, \
                i.id AS issue_id, i.number AS issue_number, c.id AS cr_id, c.project_id, \
                c.number AS cr_number, p.repo_url, \
                n.reason = 'review_requested' AND (c.status <> 'open' OR EXISTS \
                    (SELECT 1 FROM dbt.cr_reviews v WHERE v.cr_id = c.id \
                        AND v.reviewer_user_id = n.user_id AND v.head_sha = c.head_sha \
                        AND v.state = 'active')) AS answered \
           FROM dbt.plan_notices n \
           JOIN workspaces w ON w.id = n.workspace_id \
           JOIN users u ON u.id = n.user_id \
           LEFT JOIN users a ON a.id = n.actor_id \
           LEFT JOIN dbt.plan_issues i ON i.id = n.issue_id AND i.deleted_at IS NULL \
           LEFT JOIN dbt.change_requests c ON c.id = n.cr_id \
           LEFT JOIN dbt.projects p ON p.id = c.project_id \
          WHERE n.id = $1 AND {OPEN}"
    )))
    .bind(id)
    .fetch_optional(&db.pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return Look::Gone,
        Err(_) => return Look::Later,
    };
    if row.read || row.answered || !row.person || !row.workspace_active {
        return Look::Skip;
    }
    let (target, key, path, needed): (_, _, _, &[&str]) =
        match (row.issue_id, row.issue_number, row.cr_id) {
            (Some(issue), Some(n), _) => (
                issue,
                format!("EG-{n}"),
                format!("/pipelines/{}/issues/EG-{n}", row.workspace_slug),
                &[DBT_READ, DBT_PLAN_READ],
            ),
            (_, _, Some(cr)) => {
                let (Some(project), Some(n)) = (row.project_id, row.cr_number) else {
                    return Look::Skip;
                };
                let repo = repo_name(row.repo_url.as_deref().unwrap_or_default());
                (
                    cr,
                    format!("{repo}#{n}"),
                    crate::release_store::change_request_href(&row.workspace_slug, project, n),
                    if row.reason == "review_requested" {
                        &[DBT_READ, DBT_CR_READ, DBT_REVIEW]
                    } else {
                        &[DBT_READ, DBT_CR_READ]
                    },
                )
            }
            // The issue was deleted.
            _ => return Look::Skip,
        };
    match WorkspaceRepo::new(db.clone())
        .disabled_features(WorkspaceId(row.workspace_id))
        .await
    {
        Ok(off) if off.contains("dbt") => return Look::Skip,
        Ok(_) => {}
        Err(_) => return Look::Later,
    }
    match holds(db, pdp, row.workspace_id, row.user_id, needed).await {
        Ok(true) => {}
        Ok(false) => return Look::Skip,
        Err(()) => return Look::Later,
    }
    let Some(to) = row.email else {
        return Look::Skip;
    };
    Look::Send(Letter {
        to,
        workspace_id: row.workspace_id,
        workspace_name: row.workspace_name,
        user_id: row.user_id,
        target,
        reason: row.reason,
        actor_name: row.actor_name,
        key,
        path,
    })
}

/// Whether the person holds every permission in the workspace now; `Err` when nobody can say.
async fn holds(
    db: &Db,
    pdp: &Arc<dyn Pdp>,
    ws: Uuid,
    user: Uuid,
    needed: &[&str],
) -> Result<bool, ()> {
    let ctx = match egret_workspace::context::for_user(db, ws, user).await {
        Ok(ctx) => ctx,
        Err(ContextError::Inactive | ContextError::NotMember) => return Ok(false),
        Err(ContextError::Lookup(_)) => return Err(()),
    };
    for &permission in needed {
        match egret_core::authz::require(&**pdp, &ctx, permission).await {
            Ok(()) => {}
            Err(egret_core::Error::Forbidden) => return Ok(false),
            Err(_) => return Err(()),
        }
    }
    Ok(true)
}

/// `owner/name` of a repository address, without its host or any credentials in it.
fn repo_name(url: &str) -> String {
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        // `git@host:owner/name`
        None => url.split_once(':').map_or(url, |(_, path)| path),
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts: Vec<&str> = path.rsplit('/').filter(|p| !p.is_empty()).take(2).collect();
    parts.reverse();
    parts.join("/")
}

/// Marks the notice as `token`'s to send, unless the person is being or was lately mailed about
/// the same item.
pub async fn claim(db: &Db, id: Uuid, token: Uuid, letter: &Letter) -> Result<Claim, sqlx::Error> {
    let mut tx = db.pool.begin().await?;
    // The mailers of one person and item pass here one at a time.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("dbt-notice:{}:{}", letter.user_id, letter.target))
        .execute(&mut *tx)
        .await?;
    // A writer holding the row is taking the notice away or reading it: look again next round.
    let open: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT n.read_at IS NOT NULL FROM dbt.plan_notices n \
          WHERE n.id = $1 AND {OPEN} FOR UPDATE SKIP LOCKED"
    )))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match open {
        None => return Ok(Claim::Gone),
        Some(true) => return Ok(Claim::Gone),
        Some(false) => {}
    }
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dbt.plan_notices \
          WHERE user_id = $1 AND coalesce(issue_id, cr_id) = $2 AND id <> $3 \
            AND mail_state = 'due' AND mail_claimed_at > now() - make_interval(secs => $4))",
    )
    .bind(letter.user_id)
    .bind(letter.target)
    .bind(id)
    .bind(f64::from(STALE_AFTER_SECS))
    .fetch_one(&mut *tx)
    .await?;
    if busy {
        return Ok(Claim::Busy);
    }
    let lately: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dbt.plan_notice_mails \
          WHERE user_id = $1 AND target_id = $2 AND sent_at > now() - make_interval(secs => $3))",
    )
    .bind(letter.user_id)
    .bind(letter.target)
    .bind(f64::from(WINDOW_SECS))
    .fetch_one(&mut *tx)
    .await?;
    let (sql, claimed) = if lately {
        (
            "UPDATE dbt.plan_notices SET mail_state = 'skipped', mail_claim = NULL, \
                    mail_claimed_at = NULL WHERE id = $1 AND $2::uuid IS NOT NULL",
            Claim::Window,
        )
    } else {
        (
            "UPDATE dbt.plan_notices SET mail_claim = $2, mail_claimed_at = now() WHERE id = $1",
            Claim::Mine,
        )
    };
    sqlx::query(sql)
        .bind(id)
        .bind(token)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(claimed)
}

/// Marks an unclaimed notice as never to be mailed.
pub async fn skip(db: &Db, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE dbt.plan_notices n SET mail_state = 'skipped', mail_claim = NULL, \
                mail_claimed_at = NULL WHERE n.id = $1 AND {OPEN}"
    )))
    .bind(id)
    .execute(&db.pool)
    .await?;
    Ok(())
}

/// Puts an unclaimed notice off without counting a try.
pub async fn later(db: &Db, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE dbt.plan_notices n SET mail_retry_at = now() + make_interval(secs => $2) \
          WHERE n.id = $1 AND {OPEN}"
    )))
    .bind(id)
    .bind(f64::from(RETRY_SECS))
    .execute(&db.pool)
    .await?;
    Ok(())
}

/// The end of a claimed send. Returns whether the notice was still `token`'s: a claim taken
/// over changes nothing, and neither does a notice removed meanwhile.
pub async fn settle(
    db: &Db,
    id: Uuid,
    token: Uuid,
    letter: &Letter,
    sent: bool,
) -> Result<bool, sqlx::Error> {
    let mut tx = db.pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE dbt.plan_notices SET \
             mail_tries = mail_tries + 1, \
             mail_state = CASE WHEN $3 THEN 'sent' \
                               WHEN mail_tries + 1 >= $4 THEN 'failed' ELSE 'due' END, \
             mail_retry_at = CASE WHEN $3 THEN NULL ELSE now() + make_interval(secs => $5) END, \
             mail_claim = NULL, mail_claimed_at = NULL \
          WHERE id = $1 AND mail_claim = $2",
    )
    .bind(id)
    .bind(token)
    .bind(sent)
    .bind(MAX_TRIES)
    .bind(f64::from(RETRY_SECS))
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    // A mail that left fills the window even when its notice has been removed since.
    if sent {
        sqlx::query(
            "INSERT INTO dbt.plan_notice_mails (target_id, user_id) \
             SELECT $1, $2 WHERE $3 OR NOT EXISTS \
                 (SELECT 1 FROM dbt.plan_notices WHERE id = $4)",
        )
        .bind(letter.target)
        .bind(letter.user_id)
        .bind(changed)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::repo_name;

    #[test]
    fn a_repository_is_named_without_host_or_credentials() {
        for (url, name) in [
            ("https://github.com/acme/shop.git", "acme/shop"),
            ("https://bot:s3cret@github.com/acme/shop", "acme/shop"),
            ("https://bot:s3cret@git.example.test/shop.git", "shop"),
            ("git@github.com:acme/shop.git", "acme/shop"),
            ("ssh://git@host:22/group/sub/shop.git/", "sub/shop"),
            ("https://host/acme/shop.git?token=s3cret", "acme/shop"),
        ] {
            assert_eq!(repo_name(url), name, "{url}");
        }
    }
}
