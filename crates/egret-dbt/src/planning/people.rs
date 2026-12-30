//! People of the planning screens (slice A10): how a person's name is shown, and who may
//! be an assignee — an active person of the workspace who may read plans, directly or
//! through a group. Service accounts and people of another workspace are refused with the
//! same answer as an unknown id.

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
