//! People of the planning screens (slice A10): how a person's name is shown, and who may
//! be an assignee — an active person of the workspace who may read plans, directly or
//! through a group. Service accounts and people of another workspace are refused with the
//! same answer as an unknown id.

use std::collections::HashMap;

use egret_core::authz::{Resource, Subject};
use egret_core::ids::{GroupId, UserId, WorkspaceId};
use egret_dbt_api::DbtPlanningPerson;
use egret_workspace::context::ContextError;
use uuid::Uuid;

use crate::planning::errors::StoreError;
use crate::routes::DbtState;
use crate::{DBT_PLAN_READ, DBT_READ};

const PEOPLE_LIMIT: usize = 10;
const SCAN_BATCH: i64 = 100;

/// The name shown for a person whose own name is blank or looks like an email.
pub const UNNAMED_USER: &str = "Unnamed user";

/// The name shown on planning screens: a blank name or one that contains `@` (an email)
/// shows as [`UNNAMED_USER`].
pub fn display_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('@') {
        UNNAMED_USER.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Whether `user` is an active person of `ws` (not a service account) who may read plans:
/// a member directly or through a group, holding `dbt:read` and `dbt:plan:read`.
pub async fn can_read_plans(st: &DbtState, ws: Uuid, user: Uuid) -> Result<bool, StoreError> {
    let active_person: bool = sqlx::query_scalar(
        "SELECT EXISTS ( \
           SELECT 1 FROM users u \
           WHERE u.id = $1 AND u.status = 'active' \
             AND NOT EXISTS (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id) \
         )",
    )
    .bind(user)
    .fetch_one(&st.planning.db.pool)
    .await?;
    if !active_person {
        return Ok(false);
    }
    let ctx = match egret_workspace::context::for_user(&st.planning.db, ws, user).await {
        Ok(ctx) => ctx,
        Err(ContextError::Inactive | ContextError::NotMember) => return Ok(false),
        Err(ContextError::Lookup(e)) => return Err(StoreError::Core(e)),
    };
    let allowed = |result: Result<(), egret_core::Error>| -> Result<bool, StoreError> {
        match result {
            Ok(()) => Ok(true),
            Err(egret_core::Error::Forbidden) => Ok(false),
            Err(e) => Err(StoreError::Core(e)),
        }
    };
    if !allowed(egret_core::authz::require(&*st.pdp, &ctx, DBT_READ).await)? {
        return Ok(false);
    }
    allowed(egret_core::authz::require(&*st.pdp, &ctx, DBT_PLAN_READ).await)
}

/// The name shown for somebody a text names who is not a member of the workspace (any more),
/// and for an id nobody has.
pub const FORMER_MEMBER: &str = "Former member";

/// The names of those of `ids` who are active members of `ws` now.
pub async fn member_names(
    pool: &sqlx::PgPool,
    ws: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, String)> = sqlx::query_as(concat!(
        "SELECT u.id, u.name FROM users u \
          WHERE u.id = ANY($2) AND u.status = 'active' AND u.provider <> 'service' \
            AND NOT EXISTS (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id) \
            AND EXISTS ( \
              SELECT 1 FROM access_grants ag LEFT JOIN roles r ON r.id = ag.role_id \
               WHERE ((ag.scope_type = 'workspace' AND ag.scope_id = $1) \
                      OR (ag.scope_type = 'platform' AND r.name = 'platform_admin')) \
                 AND ",
        egret_auth::live_allow_grant!("ag"),
        " AND ((ag.principal_type = 'user' AND ag.principal_id = u.id) \
                      OR (ag.principal_type = 'group' AND ag.principal_id IN ( \
                            SELECT ug.group_id FROM user_groups ug WHERE ug.user_id = u.id))))"
    ))
    .bind(ws)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| (id, display_name(&name)))
        .collect())
}

/// The `mentions` of an answer: every person the text names, in order, each with the name the
/// workspace may see.
pub fn mentioned(ids: &[Uuid], names: &HashMap<Uuid, String>) -> Vec<DbtPlanningPerson> {
    ids.iter()
        .map(|id| DbtPlanningPerson {
            id: *id,
            display_name: names
                .get(id)
                .cloned()
                .unwrap_or_else(|| FORMER_MEMBER.to_string()),
            hint: None,
        })
        .collect()
}

/// Escapes the LIKE metacharacters so `%` and `_` in a search are literal characters.
fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The hint shown beside a name shared by two or more people: the first 8 hex characters of
/// the user id. It never contains the email or a part of it.
fn hint_of(id: Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

#[derive(Debug, sqlx::FromRow)]
struct Candidate {
    id: Uuid,
    display_name: String,
    groups: Vec<Uuid>,
}

/// Searches the people who may be assigned or mentioned: active non-service members of `ws`
/// whom the PDP lets read plans (`dbt:read` and `dbt:plan:read`, the same rule as
/// [`can_read_plans`]). At most 10, ordered by name and id. The match is on the display name
/// only (a blank or email-like name shows as [`UNNAMED_USER`]); the email column is never
/// searched. Equal display names get a hint. Keeps scanning every matching candidate so a
/// person behind many ineligible matches is never silently dropped.
pub async fn search_people(
    st: &DbtState,
    ws: Uuid,
    q: Option<&str>,
) -> Result<Vec<DbtPlanningPerson>, StoreError> {
    let q = q.map(str::trim).filter(|s| !s.is_empty());
    let pattern = q.map(like_escape);
    let resource = Resource::Workspace(WorkspaceId(ws));
    let mut found: Vec<Candidate> = Vec::new();
    let mut offset = 0i64;
    while found.len() < PEOPLE_LIMIT {
        // Active non-service members: a live allow grant in this workspace (direct or via a
        // group), or a platform_admin grant. Permissions themselves are decided by the PDP.
        let batch: Vec<Candidate> = sqlx::query_as(concat!(
            "WITH candidates AS ( \
               SELECT u.id, \
                      CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN $3::text \
                           ELSE btrim(u.name) END AS display_name, \
                      COALESCE((SELECT array_agg(g.group_id) FROM user_groups g \
                                 WHERE g.user_id = u.id), '{}'::uuid[]) AS groups \
                 FROM users u \
                WHERE u.status = 'active' AND u.provider <> 'service' \
                  AND NOT EXISTS (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id) \
                  AND ( \
                    EXISTS ( \
                      SELECT 1 FROM access_grants ag \
                       WHERE ag.scope_type = 'workspace' AND ag.scope_id = $1 \
                         AND ",
            egret_auth::live_allow_grant!("ag"),
            " AND ((ag.principal_type = 'user' AND ag.principal_id = u.id) \
                            OR (ag.principal_type = 'group' AND ag.principal_id IN ( \
                                  SELECT ug.group_id FROM user_groups ug WHERE ug.user_id = u.id))) \
                    ) \
                    OR EXISTS ( \
                      SELECT 1 FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
                       WHERE ag.scope_type = 'platform' AND r.name = 'platform_admin' \
                         AND ",
            egret_auth::live_allow_grant!("ag"),
            " AND ((ag.principal_type = 'user' AND ag.principal_id = u.id) \
                            OR (ag.principal_type = 'group' AND ag.principal_id IN ( \
                                  SELECT ug.group_id FROM user_groups ug WHERE ug.user_id = u.id))) \
                    ) \
                  ) \
             ) \
             SELECT id, display_name, groups FROM candidates \
             WHERE $2::text IS NULL OR display_name ILIKE '%' || $2 || '%' ESCAPE '\\' \
             ORDER BY lower(display_name), id \
             LIMIT $4 OFFSET $5"
        ))
        .bind(ws)
        .bind(&pattern)
        .bind(UNNAMED_USER)
        .bind(SCAN_BATCH)
        .bind(offset)
        .fetch_all(&st.planning.db.pool)
        .await?;
        if batch.is_empty() {
            break;
        }
        let last = (batch.len() as i64) < SCAN_BATCH;
        let subjects: Vec<Subject> = batch
            .iter()
            .map(|r| Subject {
                user_id: UserId(r.id),
                group_ids: r.groups.iter().map(|g| GroupId(*g)).collect(),
                impersonator: None,
            })
            .collect();
        let read = st
            .pdp
            .probe_many(&subjects, DBT_READ, &resource)
            .await
            .map_err(StoreError::Core)?;
        let plan = st
            .pdp
            .probe_many(&subjects, DBT_PLAN_READ, &resource)
            .await
            .map_err(StoreError::Core)?;
        for ((row, read), plan) in batch.into_iter().zip(read).zip(plan) {
            if read.allow && plan.allow {
                found.push(row);
                if found.len() == PEOPLE_LIMIT {
                    break;
                }
            }
        }
        if last || found.len() == PEOPLE_LIMIT {
            break;
        }
        offset += SCAN_BATCH;
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in &found {
        *counts.entry(row.display_name.clone()).or_default() += 1;
    }
    Ok(found
        .into_iter()
        .map(|row| {
            let hint = if counts.get(&row.display_name).copied().unwrap_or(0) > 1 {
                Some(hint_of(row.id))
            } else {
                None
            };
            DbtPlanningPerson {
                id: row.id,
                display_name: row.display_name,
                hint,
            }
        })
        .collect())
}
