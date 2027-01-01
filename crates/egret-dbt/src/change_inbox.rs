//! P4.3-D: what the Home inbox says about change requests. Derived on read from the rows the
//! review and merge gate already keep (reviews, the host block, the override reason, the loaded
//! policy), so nothing is stored twice and an item disappears when its cause does.
//!
//! Every item has `kind: change_request` and one of these `status` values:
//!
//! | status                  | who sees it                         | when                                        |
//! |-------------------------|-------------------------------------|---------------------------------------------|
//! | `changes_requested`     | the author                          | an open CR has an active `request_changes`  |
//! | `approved`              | the author                          | an open CR has an active approval, none against |
//! | `merge_blocked_by_host` | the author                          | the host refused the merge (branch protection) |
//! | `needs_review`          | a user named in an `owners` rule    | an open CR touches the rule's paths and the user has not reviewed this head |
//! | `needs_review`          | a user asked to review              | an open CR, nothing said about its head yet |
//! | `override_used`         | holders of `dbt:policy:manage`      | a CR merged in the last 7 days past an unmet gate |
//! | `policy_invalid`        | holders of `dbt:policy:manage`      | `egret.yml` on the default branch has errors |
//!
//! `needs_review` matches `user:<uuid>` owners only: roles and groups are not resolved here.

use chrono::{DateTime, Utc};
use egret_dbt_api::*;
use sqlx::PgPool;
use uuid::Uuid;

use crate::policy::any_match;
use crate::release_store::{change_request_href, project_href};

type DbtResult<T> = Result<T, crate::error::DbtApiError>;

fn internal(e: sqlx::Error) -> crate::error::DbtApiError {
    tracing::error!(error = %e, "change inbox: database error");
    egret_core::http::ApiError::from(egret_core::Error::Internal(e.into()))
}

/// The status an author's open change request shows, if any. The host block outranks the
/// reviews (nothing else can be done until it is cleared), a request for changes outranks an
/// approval.
pub(crate) fn author_status(
    host_blocked: bool,
    changes_requested: bool,
    approved: bool,
) -> Option<&'static str> {
    if host_blocked {
        Some("merge_blocked_by_host")
    } else if changes_requested {
        Some("changes_requested")
    } else if approved {
        Some("approved")
    } else {
        None
    }
}

fn item(status: &str, title: String, at: DateTime<Utc>, href: String) -> DbtInboxItem {
    DbtInboxItem {
        kind: DbtInboxKind::ChangeRequest,
        title,
        status: status.into(),
        waiting_on: None,
        updated_at: at,
        href,
    }
}

type AuthorRow = (Uuid, i32, String, Option<String>, bool, bool, DateTime<Utc>);

pub(crate) async fn items(
    pool: &PgPool,
    ws: Uuid,
    slug: &str,
    user: Uuid,
    manages_policy: bool,
    can_read_cr: bool,
    can_review: bool,
) -> DbtResult<Vec<DbtInboxItem>> {
    let mut out = Vec::new();

    // Both name pull requests, so only for someone who may read them.
    if can_read_cr {
        // The author's own open change requests.
        let rows: Vec<AuthorRow> = sqlx::query_as(
            "SELECT cr.project_id, cr.number, cr.title, cr.host_block_reason, \
                    EXISTS (SELECT 1 FROM dbt.cr_reviews v WHERE v.cr_id = cr.id \
                              AND v.state = 'active' AND v.verdict = 'request_changes'), \
                    EXISTS (SELECT 1 FROM dbt.cr_reviews v WHERE v.cr_id = cr.id \
                              AND v.state = 'active' AND v.verdict = 'approve'), \
                    cr.updated_at \
               FROM dbt.change_requests cr JOIN dbt.projects p ON p.id = cr.project_id \
              WHERE p.workspace_id = $1 AND cr.status = 'open' AND cr.author_user_id = $2 \
              ORDER BY cr.updated_at DESC LIMIT 50",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
        for (project, n, title, blocked, changes, approved, at) in rows {
            if let Some(st) = author_status(blocked.is_some(), changes, approved) {
                let t = match st {
                    "merge_blocked_by_host" => format!("#{n} {title}: the host blocks the merge"),
                    "changes_requested" => format!("#{n} {title}: changes requested"),
                    _ => format!("#{n} {title}: approved"),
                };
                out.push(item(st, t, at, change_request_href(slug, project, n)));
            }
        }

        // Open change requests whose owner rule names the caller and that they have not reviewed.
        type OwnerRow = (
            Uuid,
            i32,
            String,
            serde_json::Value,
            serde_json::Value,
            DateTime<Utc>,
            bool,
        );
        let rows: Vec<OwnerRow> = sqlx::query_as(
            "SELECT cr.project_id, cr.number, cr.title, pp.doc -> 'owners', s.files, cr.updated_at, \
                    s.verified \
               FROM dbt.change_requests cr \
               JOIN dbt.projects p ON p.id = cr.project_id \
               JOIN dbt.project_policy pp ON pp.project_id = cr.project_id \
               JOIN dbt.cr_snapshots s ON s.cr_id = cr.id AND s.head_sha = cr.head_sha \
              WHERE p.workspace_id = $1 AND cr.status = 'open' AND NOT cr.draft \
                AND cr.author_user_id IS DISTINCT FROM $2 \
                AND pp.doc -> 'owners' @> jsonb_build_array(jsonb_build_object('owners', \
                      jsonb_build_array('user:' || $2::text))) \
                AND NOT EXISTS (SELECT 1 FROM dbt.cr_reviews v WHERE v.cr_id = cr.id \
                      AND v.reviewer_user_id = $2 AND v.head_sha = cr.head_sha \
                      AND v.verdict IN ('approve','request_changes') AND v.state = 'active') \
              ORDER BY cr.updated_at DESC LIMIT 100",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
        let me = format!("user:{user}");
        for (project, n, title, owners, files, at, verified) in rows {
            let paths: Vec<String> = files
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|f| f.get("path").and_then(|p| p.as_str()).map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let owners: Vec<DbtOwnerRule> = serde_json::from_value(owners).unwrap_or_default();
            let mine = owners
                .iter()
                .any(|r| r.owners.contains(&me) && paths.iter().any(|p| any_match(&r.paths, p)));
            // An unverified list may be that of another commit, so it rules nobody in or out.
            // Opening the pull request reads the files again.
            if mine || !verified {
                let ask = if verified {
                    "needs your review"
                } else {
                    "may need your review, open it to check the files"
                };
                out.push(item(
                    "needs_review",
                    format!("#{n} {title}: {ask}"),
                    at,
                    change_request_href(slug, project, n),
                ));
            }
        }
    }

    // Asked to review and nothing said about this head yet. Someone who lost access sees none.
    if can_review {
        let rows: Vec<(Uuid, i32, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT cr.project_id, cr.number, cr.title, cr.updated_at \
               FROM dbt.cr_review_requests q \
               JOIN dbt.change_requests cr ON cr.id = q.cr_id \
               JOIN dbt.projects p ON p.id = cr.project_id \
              WHERE p.workspace_id = $1 AND q.user_id = $2 AND cr.status = 'open' \
                AND NOT EXISTS (SELECT 1 FROM dbt.cr_reviews v WHERE v.cr_id = cr.id \
                      AND v.reviewer_user_id = $2 AND v.head_sha = cr.head_sha \
                      AND v.state = 'active') \
              ORDER BY cr.updated_at DESC LIMIT 100",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
        for (project, n, title, at) in rows {
            let href = change_request_href(slug, project, n);
            // Also an owner of a changed path: one item.
            if !out
                .iter()
                .any(|i| i.status == "needs_review" && i.href == href)
            {
                out.push(item(
                    "needs_review",
                    format!("#{n} {title}: needs your review"),
                    at,
                    href,
                ));
            }
        }
    }

    if manages_policy {
        let rows: Vec<(Uuid, i32, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT cr.project_id, cr.number, cr.title, COALESCE(cr.merged_at, cr.updated_at) \
               FROM dbt.change_requests cr JOIN dbt.projects p ON p.id = cr.project_id \
              WHERE p.workspace_id = $1 AND cr.status = 'merged' \
                AND cr.merge_override_reason IS NOT NULL \
                AND COALESCE(cr.merged_at, cr.updated_at) > now() - interval '7 days' \
              ORDER BY 4 DESC LIMIT 50",
        )
        .bind(ws)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
        for (project, n, title, at) in rows {
            out.push(item(
                "override_used",
                // The title is the pull request's: only for someone who may read it.
                if can_read_cr {
                    format!("#{n} {title}: merged with the gate overridden")
                } else {
                    format!("#{n}: merged with the gate overridden")
                },
                at,
                change_request_href(slug, project, n),
            ));
        }
        let rows: Vec<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT p.id, p.name, pp.loaded_at FROM dbt.project_policy pp \
               JOIN dbt.projects p ON p.id = pp.project_id \
              WHERE p.workspace_id = $1 AND jsonb_array_length(pp.errors) > 0 \
              ORDER BY pp.loaded_at DESC LIMIT 50",
        )
        .bind(ws)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
        for (project, name, at) in rows {
            out.push(item(
                "policy_invalid",
                format!("{name}: egret.yml has errors, the last valid policy stays in force"),
                at,
                project_href(slug, project),
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_author_sees_the_most_urgent_thing_first() {
        assert_eq!(
            author_status(true, true, true),
            Some("merge_blocked_by_host")
        );
        assert_eq!(author_status(false, true, true), Some("changes_requested"));
        assert_eq!(author_status(false, false, true), Some("approved"));
        assert_eq!(author_status(false, false, false), None);
    }
}
