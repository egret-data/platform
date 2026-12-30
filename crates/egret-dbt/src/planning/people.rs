//! People of the planning screens (slice A10): how a person's name is shown, and who may
//! be an assignee — an active person of the workspace who may read plans, directly or
//! through a group. Service accounts and people of another workspace are refused with the
//! same answer as an unknown id.

use std::collections::HashMap;

use egret_dbt_api::DbtPlanningPerson;
use uuid::Uuid;

use crate::planning::errors::StoreError;
use crate::planning::store::PersonGate;
use crate::routes::DbtState;
use crate::{DBT_PLAN_READ, DBT_READ};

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
        Err(_) => return Ok(false),
    };
    let read = egret_core::authz::require(&*st.pdp, &ctx, DBT_READ)
        .await
        .is_ok();
    if !read {
        return Ok(false);
    }
    let plan = egret_core::authz::require(&*st.pdp, &ctx, DBT_PLAN_READ)
        .await
        .is_ok();
    Ok(plan)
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

/// Searches the people who may be assigned or mentioned: active non-service people of `ws`
/// who hold `dbt:read` and `dbt:plan:read`, directly or through a group. At most 10, ordered
/// by name and id. The match is on the display name only (a blank or email-like name shows
/// as [`UNNAMED_USER`]); the email column is never searched. Equal display names get a hint.
pub async fn search_people(
    st: &DbtState,
    ws: Uuid,
    q: Option<&str>,
) -> Result<Vec<DbtPlanningPerson>, StoreError> {
    let q = q.map(str::trim).filter(|s| !s.is_empty());
    let pattern = q.map(like_escape);
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "WITH eligible AS ( \
           SELECT u.id, \
                  CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN $3::text \
                       ELSE btrim(u.name) END AS display_name \
           FROM users u \
           WHERE u.status = 'active' AND u.provider <> 'service' \
             AND NOT EXISTS (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id) \
             AND EXISTS ( \
               SELECT 1 FROM access_grants g \
               JOIN role_permissions rp ON rp.role_id = g.role_id \
                                            AND rp.permission = 'dbt:read' \
               WHERE g.scope_type = 'workspace' AND g.scope_id = $1 AND g.effect = 'allow' \
                 AND (g.expires_at IS NULL OR g.expires_at > now()) \
                 AND ((g.principal_type = 'user' AND g.principal_id = u.id) \
                   OR (g.principal_type = 'group' AND g.principal_id IN ( \
                         SELECT ug.group_id FROM user_groups ug WHERE ug.user_id = u.id))) \
             ) \
             AND EXISTS ( \
               SELECT 1 FROM access_grants g \
               JOIN role_permissions rp ON rp.role_id = g.role_id \
                                            AND rp.permission = 'dbt:plan:read' \
               WHERE g.scope_type = 'workspace' AND g.scope_id = $1 AND g.effect = 'allow' \
                 AND (g.expires_at IS NULL OR g.expires_at > now()) \
                 AND ((g.principal_type = 'user' AND g.principal_id = u.id) \
                   OR (g.principal_type = 'group' AND g.principal_id IN ( \
                         SELECT ug.group_id FROM user_groups ug WHERE ug.user_id = u.id))) \
             ) \
         ) \
         SELECT id, display_name FROM eligible \
         WHERE $2::text IS NULL OR display_name ILIKE '%' || $2 || '%' ESCAPE '\\' \
         ORDER BY lower(display_name), id \
         LIMIT 10",
    )
    .bind(ws)
    .bind(&pattern)
    .bind(UNNAMED_USER)
    .fetch_all(&st.planning.db.pool)
    .await?;

    let mut counts: HashMap<String, usize> = HashMap::new();
    for (_, name) in &rows {
        *counts.entry(name.clone()).or_default() += 1;
    }
    Ok(rows
        .into_iter()
        .map(|(id, display_name)| {
            let hint = if counts.get(&display_name).copied().unwrap_or(0) > 1 {
                Some(hint_of(id))
            } else {
                None
            };
            DbtPlanningPerson {
                id,
                display_name,
                hint,
            }
        })
        .collect())
}

/// The person gate the issue handlers pass into the store: assignees are checked through
/// the workspace's PDP.
pub struct PdpGate<'a> {
    pub st: &'a DbtState,
    pub ws: Uuid,
}

#[async_trait::async_trait]
impl PersonGate for PdpGate<'_> {
    async fn may_assign(&self, user: Uuid) -> Result<bool, StoreError> {
        can_read_plans(self.st, self.ws, user).await
    }
}
