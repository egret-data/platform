//! Issues, sub-issues, the board and milestones (slice A10).
//!
//! T1a seeds the permissions and adds these gates; the routes, shapes and handlers arrive in
//! T1b.

use egret_core::WorkspaceContext;

use crate::change_api::need_to;
use crate::error::DbtApiError;
use crate::routes::DbtState;
use crate::{DBT_PLAN_READ, DBT_PLAN_WRITE};

/// `dbt:read` and `dbt:plan:read`. The `&st, &ctx` form is what `catalog_drift` scans for.
#[allow(clippy::needless_borrow)]
pub async fn need_read(st: &DbtState, ctx: &WorkspaceContext) -> Result<(), DbtApiError> {
    need_to(&st, &ctx, DBT_PLAN_READ, "view the plan").await
}

/// `dbt:read` and `dbt:plan:write`. The `&st, &ctx` form is what `catalog_drift` scans for.
#[allow(clippy::needless_borrow)]
pub async fn need_write(st: &DbtState, ctx: &WorkspaceContext) -> Result<(), DbtApiError> {
    need_to(&st, &ctx, DBT_PLAN_WRITE, "change plan items").await
}
