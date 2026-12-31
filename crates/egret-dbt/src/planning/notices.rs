//! Stored notices (slice A10 T6): a mention, an assignment or a review request that a person
//! finds in the Home inbox and, when not read, by mail.
//!
//! Every write here runs in the transaction of the change that causes it, after that change's
//! own row locks, and takes people in the order of their ids, so two writes cannot deadlock on
//! the notices.

use chrono::{DateTime, Utc};
use egret_dbt_api::{DbtInboxItem, DbtInboxKind};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::release_store::change_request_href;

/// What a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Issue(Uuid),
    ChangeRequest { cr: Uuid, project: Uuid },
}

impl Target {
    fn columns(self) -> (Option<Uuid>, Option<Uuid>, Option<Uuid>) {
        match self {
            Target::Issue(id) => (Some(id), None, None),
            Target::ChangeRequest { cr, project } => (None, Some(cr), Some(project)),
        }
    }
}

/// Notices for the people `added` to the text `source`. Nobody is told twice about one text,
/// and the writer is never told of their own mention.
pub async fn mention(
    conn: &mut PgConnection,
    ws: Uuid,
    target: Target,
    source: Uuid,
    actor: Uuid,
    added: &[Uuid],
) -> Result<(), sqlx::Error> {
    if added.is_empty() {
        return Ok(());
    }
    let (issue, cr, project) = target.columns();
    sqlx::query(
        "WITH fresh AS ( \
           INSERT INTO dbt.plan_mentioned \
             (user_id, source_id, workspace_id, issue_id, cr_id, project_id) \
           SELECT u, $2, $1, $3, $4, $5 FROM unnest($7::uuid[]) AS u WHERE u <> $6 \
           GROUP BY u ORDER BY u \
           ON CONFLICT DO NOTHING RETURNING user_id) \
         INSERT INTO dbt.plan_notices \
           (workspace_id, user_id, actor_id, reason, issue_id, cr_id, project_id, source_id) \
         SELECT $1, user_id, $6, 'mentioned', $3, $4, $5, $2 FROM fresh ORDER BY user_id \
         ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(source)
    .bind(issue)
    .bind(cr)
    .bind(project)
    .bind(actor)
    .bind(added)
    .execute(conn)
    .await?;
    Ok(())
}

/// The people `removed` from the text `source` lose their mention notice.
pub async fn unmention(
    conn: &mut PgConnection,
    source: Uuid,
    removed: &[Uuid],
) -> Result<(), sqlx::Error> {
    if removed.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM dbt.plan_notices \
         WHERE source_id = $1 AND reason = 'mentioned' AND user_id = ANY($2)",
    )
    .bind(source)
    .bind(removed)
    .execute(conn)
    .await?;
    Ok(())
}

/// The text `source` (a comment) is deleted.
pub async fn remove_text(conn: &mut PgConnection, source: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM dbt.plan_notices WHERE source_id = $1 AND reason = 'mentioned'")
        .bind(source)
        .execute(conn)
        .await?;
    Ok(())
}

/// The issue is deleted (softly, so no cascade runs).
pub async fn remove_issue(conn: &mut PgConnection, issue: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM dbt.plan_notices WHERE issue_id = $1")
        .bind(issue)
        .execute(conn)
        .await?;
    Ok(())
}

/// Notices for people newly assigned to the issue.
pub async fn assigned(
    conn: &mut PgConnection,
    ws: Uuid,
    issue: Uuid,
    actor: Uuid,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    direct(
        conn,
        ws,
        "assigned",
        Target::Issue(issue),
        issue,
        actor,
        users,
    )
    .await
}

/// Notices for people newly asked to review the pull request.
pub async fn review_requested(
    conn: &mut PgConnection,
    ws: Uuid,
    cr: Uuid,
    project: Uuid,
    actor: Uuid,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    let target = Target::ChangeRequest { cr, project };
    direct(conn, ws, "review_requested", target, cr, actor, users).await
}

async fn direct(
    conn: &mut PgConnection,
    ws: Uuid,
    reason: &str,
    target: Target,
    source: Uuid,
    actor: Uuid,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    if users.is_empty() {
        return Ok(());
    }
    let (issue, cr, project) = target.columns();
    sqlx::query(
        "INSERT INTO dbt.plan_notices \
           (workspace_id, user_id, actor_id, reason, issue_id, cr_id, project_id, source_id) \
         SELECT $1, u, $6, $8, $3, $4, $5, $2 FROM unnest($7::uuid[]) AS u WHERE u <> $6 \
         GROUP BY u ORDER BY u \
         ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(source)
    .bind(issue)
    .bind(cr)
    .bind(project)
    .bind(actor)
    .bind(users)
    .bind(reason)
    .execute(conn)
    .await?;
    Ok(())
}

/// People taken off the issue lose their assignment notice.
pub async fn unassigned(
    conn: &mut PgConnection,
    issue: Uuid,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    withdraw(conn, "assigned", issue, users).await
}

/// People no longer asked to review lose their request notice.
pub async fn review_withdrawn(
    conn: &mut PgConnection,
    cr: Uuid,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    withdraw(conn, "review_requested", cr, users).await
}

async fn withdraw(
    conn: &mut PgConnection,
    reason: &str,
    source: Uuid,
    users: &[Uuid],
) -> Result<(), sqlx::Error> {
    if users.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM dbt.plan_notices WHERE source_id = $1 AND reason = $2 AND user_id = ANY($3)",
    )
    .bind(source)
    .bind(reason)
    .bind(users)
    .execute(conn)
    .await?;
    Ok(())
}

/// The person opened the issue: their own notices of it are read.
pub async fn mark_issue_read(
    pool: &PgPool,
    ws: Uuid,
    issue: Uuid,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE dbt.plan_notices SET read_at = now() \
         WHERE user_id = $1 AND workspace_id = $2 AND issue_id = $3 AND read_at IS NULL",
    )
    .bind(user)
    .bind(ws)
    .bind(issue)
    .execute(pool)
    .await?;
    Ok(())
}

/// The person opened the pull request: their own notices of it are read.
pub async fn mark_cr_read(
    pool: &PgPool,
    ws: Uuid,
    cr: Uuid,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE dbt.plan_notices SET read_at = now() \
         WHERE user_id = $1 AND workspace_id = $2 AND cr_id = $3 AND read_at IS NULL",
    )
    .bind(user)
    .bind(ws)
    .bind(cr)
    .execute(pool)
    .await?;
    Ok(())
}

/// Newest issues, and newest pull requests, the Home inbox lists.
const INBOX_LIMIT: i64 = 50;

/// The unread mentions and assignments of one person, one item per issue or pull request.
/// `issues` and `pull_requests` say what the person may see now; the other side is left out.
/// A review request makes no item: the pull request's own `needs_review` already says it.
pub(crate) async fn inbox_items(
    pool: &PgPool,
    ws: Uuid,
    slug: &str,
    user: Uuid,
    issues: bool,
    pull_requests: bool,
) -> Result<Vec<DbtInboxItem>, sqlx::Error> {
    let item = |status: &str, title, updated_at, href| DbtInboxItem {
        kind: DbtInboxKind::PlanNotice,
        title,
        status: status.into(),
        waiting_on: None,
        updated_at,
        href,
    };
    let mut out = Vec::new();
    if issues {
        let rows: Vec<(i32, String, bool, DateTime<Utc>)> = sqlx::query_as(
            "SELECT i.number, i.title, bool_or(n.reason = 'assigned'), max(n.created_at) \
               FROM dbt.plan_notices n \
               JOIN dbt.plan_issues i ON i.id = n.issue_id AND i.deleted_at IS NULL \
              WHERE n.user_id = $1 AND n.workspace_id = $2 AND n.read_at IS NULL \
                AND n.reason IN ('mentioned', 'assigned') \
              GROUP BY i.id ORDER BY max(n.created_at) DESC LIMIT $3",
        )
        .bind(user)
        .bind(ws)
        .bind(INBOX_LIMIT)
        .fetch_all(pool)
        .await?;
        for (number, title, assigned, at) in rows {
            let status = if assigned { "assigned" } else { "mentioned" };
            let href = format!("/pipelines/{slug}/issues/EG-{number}");
            out.push(item(status, format!("EG-{number} {title}"), at, href));
        }
    }
    if pull_requests {
        let rows: Vec<(Uuid, i32, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT c.project_id, c.number, c.title, max(n.created_at) \
               FROM dbt.plan_notices n \
               JOIN dbt.change_requests c ON c.id = n.cr_id \
               JOIN dbt.projects p ON p.id = c.project_id \
                AND p.workspace_id = n.workspace_id \
              WHERE n.user_id = $1 AND n.workspace_id = $2 AND n.read_at IS NULL \
                AND n.reason = 'mentioned' \
              GROUP BY c.id ORDER BY max(n.created_at) DESC LIMIT $3",
        )
        .bind(user)
        .bind(ws)
        .bind(INBOX_LIMIT)
        .fetch_all(pool)
        .await?;
        for (project, number, title, at) in rows {
            let href = change_request_href(slug, project, number);
            out.push(item("mentioned", format!("#{number} {title}"), at, href));
        }
    }
    Ok(out)
}
