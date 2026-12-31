//! Persistence of reviews and of the host-login identity map (P4.3-A). Every statement is scoped
//! to a change request of a project of the caller's workspace, so an id from another workspace
//! finds nothing.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use sqlx::{FromRow, Postgres, Transaction};
use std::collections::HashMap;
use uuid::Uuid;

use crate::change_store::{internal, ChangeRepo};
use crate::githost::{HostReview, HostReviewState};

/// A review with its reviewer resolved: the egret user it was submitted by, or the user an admin
/// mapped the host login to (resolved on read, so a mapping made later applies to old reviews).
#[derive(Debug, Clone, FromRow)]
pub struct ReviewRow {
    pub id: Uuid,
    pub verdict: String,
    pub state: String,
    pub source: String,
    pub user_id: Option<Uuid>,
    pub user_name: Option<String>,
    pub login: Option<String>,
    pub head_sha: String,
    pub body: Option<String>,
    pub submitted_at: DateTime<Utc>,
    pub dismissed_by: Option<Uuid>,
    pub dismissed_by_name: Option<String>,
    pub dismiss_reason: Option<String>,
}

const REVIEW_SELECT: &str = "SELECT r.id, r.verdict, r.state, r.source, \
    COALESCE(r.reviewer_user_id, hi.user_id) AS user_id, \
    COALESCE(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN NULL ELSE btrim(u.name) END, NULLIF(r.reviewer_login, ''), 'Unknown user') AS user_name, r.reviewer_login AS login, \
    r.head_sha, r.body, r.submitted_at, r.dismissed_by, \
    COALESCE(CASE WHEN btrim(du.name) = '' OR du.name LIKE '%@%' THEN NULL ELSE btrim(du.name) END, 'Unknown user') AS dismissed_by_name, r.dismiss_reason \
    FROM dbt.cr_reviews r JOIN dbt.projects p ON p.id = r.project_id \
    LEFT JOIN dbt.host_identities hi ON hi.workspace_id = p.workspace_id \
        AND hi.host_kind = 'github' AND r.reviewer_user_id IS NULL \
        AND lower(hi.login) = lower(r.reviewer_login) \
    LEFT JOIN users u ON u.id = COALESCE(r.reviewer_user_id, hi.user_id) \
    LEFT JOIN users du ON du.id = r.dismissed_by \
    WHERE p.workspace_id = $1 AND r.cr_id = $2";

/// Why a write on a review was refused before it touched anything.
#[derive(Debug)]
pub enum ReviewWrite {
    NotOpen,
    HeadChanged,
    NotFound,
    Db(Error),
}

impl From<Error> for ReviewWrite {
    fn from(e: Error) -> Self {
        Self::Db(e)
    }
}

fn db(e: sqlx::Error) -> ReviewWrite {
    ReviewWrite::Db(internal(e))
}

/// SQL: the user `u` belongs to the workspace `$1`, directly or through a group.
macro_rules! member_of_workspace {
    () => {
        "(EXISTS (SELECT 1 FROM access_grants g WHERE g.scope_type = 'workspace' \
                  AND g.scope_id = $1 AND g.principal_type = 'user' AND g.principal_id = u.id \
                  AND (g.expires_at IS NULL OR g.expires_at > now())) \
          OR EXISTS (SELECT 1 FROM access_grants g \
                     JOIN user_groups ug ON ug.group_id = g.principal_id \
                     WHERE g.scope_type = 'workspace' AND g.scope_id = $1 \
                       AND g.principal_type = 'group' AND ug.user_id = u.id \
                       AND (g.expires_at IS NULL OR g.expires_at > now())))"
    };
}

#[derive(Debug, Clone, FromRow)]
pub struct IdentityRow {
    pub login: String,
    pub user_id: Uuid,
    pub user_name: Option<String>,
    pub confirmed_by: Option<Uuid>,
    pub confirmed_by_name: Option<String>,
    pub confirmed_at: DateTime<Utc>,
}

async fn event(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    cr: Uuid,
    kind: &str,
    actor: Option<Uuid>,
    data: serde_json::Value,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(project)
    .bind(cr)
    .bind(kind)
    .bind(actor)
    .bind(data)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Called inside `apply_pr` when the head moved: reviews of an older commit stay in the history
/// and stop counting. Returns how many went stale.
pub(crate) async fn mark_stale(
    tx: &mut Transaction<'_, Postgres>,
    project: Uuid,
    cr: Uuid,
    new_head: &str,
    actor: Option<Uuid>,
) -> Result<usize> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE dbt.cr_reviews SET state = 'stale', updated_at = now() \
         WHERE cr_id = $1 AND state = 'active' AND head_sha <> $2 RETURNING id",
    )
    .bind(cr)
    .bind(new_head)
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    for id in &ids {
        event(
            tx,
            project,
            cr,
            "review_stale",
            actor,
            serde_json::json!({"review_id": id, "head_sha": new_head}),
        )
        .await
        .map_err(internal)?;
    }
    Ok(ids.len())
}

/// A review with the change request it belongs to, for reading many change requests at once.
#[derive(Debug, FromRow)]
pub struct CrReviewRow {
    pub cr_id: Uuid,
    #[sqlx(flatten)]
    pub row: ReviewRow,
}

impl ChangeRepo {
    /// The reviews of many change requests in one statement, newest first.
    pub async fn list_reviews_many(&self, ws: Uuid, crs: &[Uuid]) -> Result<Vec<CrReviewRow>> {
        let q = REVIEW_SELECT
            .replacen("SELECT ", "SELECT r.cr_id, ", 1)
            .replacen("r.cr_id = $2", "r.cr_id = ANY($2)", 1);
        let q = format!("{q} ORDER BY r.submitted_at DESC, r.id DESC");
        sqlx::query_as(sqlx::AssertSqlSafe(q))
            .bind(ws)
            .bind(crs)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    pub async fn list_reviews(&self, ws: Uuid, cr: Uuid) -> Result<Vec<ReviewRow>> {
        let q = format!("{REVIEW_SELECT} ORDER BY r.submitted_at DESC, r.id DESC");
        sqlx::query_as(sqlx::AssertSqlSafe(q))
            .bind(ws)
            .bind(cr)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    /// The reviews with these ids, in one query.
    pub async fn reviews_by_id(&self, ws: Uuid, cr: Uuid, ids: &[Uuid]) -> Result<Vec<ReviewRow>> {
        let q = format!("{REVIEW_SELECT} AND r.id = ANY($3)");
        sqlx::query_as(sqlx::AssertSqlSafe(q))
            .bind(ws)
            .bind(cr)
            .bind(ids)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    pub async fn get_review(&self, ws: Uuid, cr: Uuid, id: Uuid) -> Result<Option<ReviewRow>> {
        let q = format!("{REVIEW_SELECT} AND r.id = $3");
        sqlx::query_as(sqlx::AssertSqlSafe(q))
            .bind(ws)
            .bind(cr)
            .bind(id)
            .fetch_optional(&self.db.pool)
            .await
            .map_err(internal)
    }

    /// An egret review. The change request row is locked, so "still open" and "still at this
    /// head" hold when the review is written.
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_review(
        &self,
        project: Uuid,
        number: i32,
        head_sha: &str,
        user: Uuid,
        verdict: &str,
        body: Option<&str>,
    ) -> std::result::Result<Uuid, ReviewWrite> {
        let mut tx = self.db.pool.begin().await.map_err(db)?;
        let cur: Option<(Uuid, String, String)> = sqlx::query_as(
            "SELECT id, status, head_sha FROM dbt.change_requests \
             WHERE project_id = $1 AND number = $2 FOR UPDATE",
        )
        .bind(project)
        .bind(number)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some((cr, status, head)) = cur else {
            return Err(ReviewWrite::Db(Error::NotFound("pull request".into())));
        };
        if status != "open" {
            return Err(ReviewWrite::NotOpen);
        }
        if head != head_sha {
            return Err(ReviewWrite::HeadChanged);
        }
        if verdict != "comment" {
            // The same person's earlier verdict on this commit is replaced by the new one.
            sqlx::query(
                "UPDATE dbt.cr_reviews SET state = 'dismissed', dismiss_reason = 'superseded', \
                   updated_at = now() \
                 WHERE cr_id = $1 AND reviewer_user_id = $2 AND head_sha = $3 \
                   AND state = 'active' AND verdict <> 'comment'",
            )
            .bind(cr)
            .bind(user)
            .bind(head_sha)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.cr_reviews (project_id, cr_id, reviewer_user_id, verdict, source, \
               head_sha, body) VALUES ($1, $2, $3, $4, 'egret', $5, $6) RETURNING id",
        )
        .bind(project)
        .bind(cr)
        .bind(user)
        .bind(verdict)
        .bind(head_sha)
        .bind(body)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        event(
            &mut tx,
            project,
            cr,
            "review_submitted",
            Some(user),
            serde_json::json!({"review_id": id, "verdict": verdict, "head_sha": head_sha}),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(id)
    }

    /// Marks a review dismissed (it stays in the history). Dismissing one already dismissed
    /// changes nothing.
    pub async fn dismiss_review(
        &self,
        project: Uuid,
        number: i32,
        review: Uuid,
        by: Uuid,
        reason: &str,
    ) -> std::result::Result<(), ReviewWrite> {
        let mut tx = self.db.pool.begin().await.map_err(db)?;
        let cur: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT id, status FROM dbt.change_requests \
             WHERE project_id = $1 AND number = $2 FOR UPDATE",
        )
        .bind(project)
        .bind(number)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some((cr, status)) = cur else {
            return Err(ReviewWrite::Db(Error::NotFound("pull request".into())));
        };
        let state: Option<String> =
            sqlx::query_scalar("SELECT state FROM dbt.cr_reviews WHERE id = $1 AND cr_id = $2")
                .bind(review)
                .bind(cr)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        match state.as_deref() {
            None => return Err(ReviewWrite::NotFound),
            Some("dismissed") => return Ok(()),
            _ => {}
        }
        if status != "open" {
            return Err(ReviewWrite::NotOpen);
        }
        sqlx::query(
            "UPDATE dbt.cr_reviews SET state = 'dismissed', dismissed_by = $2, \
               dismiss_reason = $3, updated_at = now() WHERE id = $1",
        )
        .bind(review)
        .bind(by)
        .bind(reason)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        event(
            &mut tx,
            project,
            cr,
            "review_dismissed",
            Some(by),
            serde_json::json!({"review_id": review}),
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Reads what the host holds into `cr_reviews` (idempotent by the host's review id).
    /// Returns how many rows changed.
    pub async fn sync_host_reviews(
        &self,
        project: Uuid,
        cr: Uuid,
        head_sha: &str,
        reviews: &[HostReview],
    ) -> Result<usize> {
        let mut changed = 0;
        for r in reviews {
            let sha_ok = r.commit_id.len() == 40
                && r.commit_id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            let verdict = match r.state {
                HostReviewState::Approved => Some("approve"),
                HostReviewState::ChangesRequested => Some("request_changes"),
                HostReviewState::Commented => Some("comment"),
                HostReviewState::Dismissed | HostReviewState::Pending => None,
            };
            let mut tx = self.db.pool.begin().await.map_err(internal)?;
            let cur: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT id, state FROM dbt.cr_reviews \
                 WHERE cr_id = $1 AND host_review_id = $2 FOR UPDATE",
            )
            .bind(cr)
            .bind(&r.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
            match (cur, verdict) {
                (None, Some(v)) if sha_ok => {
                    let state = if r.commit_id == head_sha {
                        "active"
                    } else {
                        "stale"
                    };
                    let id: Uuid = sqlx::query_scalar(
                        "INSERT INTO dbt.cr_reviews (project_id, cr_id, reviewer_login, verdict, \
                           state, source, host_review_id, head_sha, body, submitted_at) \
                         VALUES ($1, $2, $3, $4, $5, 'github', $6, $7, $8, \
                           COALESCE($9, now())) RETURNING id",
                    )
                    .bind(project)
                    .bind(cr)
                    .bind(&r.login)
                    .bind(v)
                    .bind(state)
                    .bind(&r.id)
                    .bind(&r.commit_id)
                    .bind(&r.body)
                    .bind(r.submitted_at)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(internal)?;
                    event(
                        &mut tx,
                        project,
                        cr,
                        "review_synced",
                        None,
                        serde_json::json!({"review_id": id, "verdict": v, "login": r.login}),
                    )
                    .await
                    .map_err(internal)?;
                    changed += 1;
                }
                (Some((id, state)), None)
                    if r.state == HostReviewState::Dismissed && state != "dismissed" =>
                {
                    sqlx::query(
                        "UPDATE dbt.cr_reviews SET state = 'dismissed', \
                               dismiss_reason = 'dismissed on the host', updated_at = now() \
                             WHERE id = $1",
                    )
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                    event(
                        &mut tx,
                        project,
                        cr,
                        "review_dismissed",
                        None,
                        serde_json::json!({"review_id": id, "login": r.login}),
                    )
                    .await
                    .map_err(internal)?;
                    changed += 1;
                }
                _ => {}
            }
            tx.commit().await.map_err(internal)?;
        }
        Ok(changed)
    }

    /// Queues the `egret/review` status of `sha`, unless the project has no host or the last one
    /// queued for this commit already says the same.
    pub async fn enqueue_review_status(
        &self,
        project: Uuid,
        sha: &str,
        state: &str,
        description: &str,
    ) {
        let desc: String = description.chars().take(140).collect();
        let r = sqlx::query(
            "INSERT INTO dbt.git_status_outbox (project_id, sha, context, state, description) \
             SELECT $1, $2, 'egret/review', $3, $4 \
             WHERE EXISTS (SELECT 1 FROM dbt.git_hosts WHERE project_id = $1) \
               AND NOT EXISTS (SELECT 1 FROM ( \
                   SELECT state, description FROM dbt.git_status_outbox \
                   WHERE project_id = $1 AND sha = $2 AND context = 'egret/review' \
                   ORDER BY created_at DESC, id DESC LIMIT 1) l \
                 WHERE l.state = $3 AND l.description = $4)",
        )
        .bind(project)
        .bind(sha)
        .bind(state)
        .bind(desc)
        .execute(&self.db.pool)
        .await;
        if let Err(e) = r {
            tracing::warn!(error = %e, "review status outbox: could not queue a status");
        }
    }

    /// Group ids of a user (for the permission probe of someone other than the caller).
    pub async fn group_ids_of(&self, user: Uuid) -> Result<Vec<Uuid>> {
        sqlx::query_scalar("SELECT group_id FROM user_groups WHERE user_id = $1")
            .bind(user)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    /// The user an admin confirmed for a host login, if any.
    pub async fn identity_user(&self, ws: Uuid, login: &str) -> Result<Option<Uuid>> {
        sqlx::query_scalar(
            "SELECT user_id FROM dbt.host_identities \
             WHERE workspace_id = $1 AND host_kind = 'github' AND lower(login) = lower($2)",
        )
        .bind(ws)
        .bind(login)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Display name and the confirmed host login of users. A pull request page shows the name, so
    /// it is never an email address: the name without `@`, else the login. Only people of the
    /// workspace are named; anyone else is `Unknown user`.
    pub async fn user_labels(
        &self,
        ws: Uuid,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, String, Option<String>)>> {
        sqlx::query_as(concat!(
            "SELECT u.id, CASE WHEN ",
            member_of_workspace!(),
            " THEN COALESCE(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN NULL \
                    ELSE btrim(u.name) END, i.login, 'Unknown user') \
                    ELSE 'Unknown user' END, i.login \
               FROM users u \
               LEFT JOIN LATERAL (SELECT h.login FROM dbt.host_identities h \
                      WHERE h.workspace_id = $1 AND h.user_id = u.id AND h.host_kind = 'github' \
                      ORDER BY h.confirmed_at LIMIT 1) i ON true \
              WHERE u.id = ANY($2)"
        ))
        .bind(ws)
        .bind(ids)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Whether the user belongs to the workspace, directly or through a group.
    pub async fn is_workspace_user(&self, ws: Uuid, user: Uuid) -> Result<bool> {
        sqlx::query_scalar(concat!(
            "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $2 AND ",
            member_of_workspace!(),
            ")"
        ))
        .bind(ws)
        .bind(user)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn list_identities(&self, ws: Uuid) -> Result<Vec<IdentityRow>> {
        let mut rows: Vec<IdentityRow> = sqlx::query_as(
            "SELECT hi.login, hi.user_id, NULL::text AS user_name, \
               hi.confirmed_by, NULL::text AS confirmed_by_name, hi.confirmed_at \
             FROM dbt.host_identities hi \
             WHERE hi.workspace_id = $1 AND hi.host_kind = 'github' \
             ORDER BY lower(hi.login)",
        )
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let ids: Vec<Uuid> = rows
            .iter()
            .flat_map(|r| [Some(r.user_id), r.confirmed_by])
            .flatten()
            .collect();
        let labels: HashMap<Uuid, String> = self
            .user_labels(ws, &ids)
            .await?
            .into_iter()
            .map(|(id, name, _)| (id, name))
            .collect();
        for row in &mut rows {
            row.user_name = labels.get(&row.user_id).cloned();
            row.confirmed_by_name = row.confirmed_by.and_then(|id| labels.get(&id).cloned());
        }
        Ok(rows)
    }

    pub async fn put_identity(
        &self,
        ws: Uuid,
        login: &str,
        user: Uuid,
        by: Uuid,
    ) -> Result<IdentityRow> {
        sqlx::query(
            "INSERT INTO dbt.host_identities (workspace_id, host_kind, login, user_id, confirmed_by) \
             VALUES ($1, 'github', $2, $3, $4) \
             ON CONFLICT (workspace_id, host_kind, lower(login)) \
             DO UPDATE SET login = EXCLUDED.login, user_id = EXCLUDED.user_id, \
               confirmed_by = EXCLUDED.confirmed_by, confirmed_at = now()",
        )
        .bind(ws)
        .bind(login)
        .bind(user)
        .bind(by)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        self.list_identities(ws)
            .await?
            .into_iter()
            .find(|i| i.login.eq_ignore_ascii_case(login))
            .ok_or_else(|| Error::NotFound("host identity".into()))
    }

    pub async fn delete_identity(&self, ws: Uuid, login: &str) -> Result<bool> {
        let n = sqlx::query(
            "DELETE FROM dbt.host_identities \
             WHERE workspace_id = $1 AND host_kind = 'github' AND lower(login) = lower($2)",
        )
        .bind(ws)
        .bind(login)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(n > 0)
    }

    /// Open change requests (project, number) of the workspace that hold a host review by `login`.
    pub async fn open_crs_reviewed_by(&self, ws: Uuid, login: &str) -> Result<Vec<(Uuid, i32)>> {
        sqlx::query_as(
            "SELECT DISTINCT cr.project_id, cr.number FROM dbt.cr_reviews r \
             JOIN dbt.change_requests cr ON cr.id = r.cr_id \
             JOIN dbt.projects p ON p.id = cr.project_id \
             WHERE p.workspace_id = $1 AND cr.status = 'open' AND r.source = 'github' \
               AND lower(r.reviewer_login) = lower($2)",
        )
        .bind(ws)
        .bind(login)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }
}
