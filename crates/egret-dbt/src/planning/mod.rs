//! Issues, sub-issues, the board and milestones (slice A10).
//!
//! T1a seeds the permissions and adds these gates; T1b adds the contract: the shapes
//! (`egret-dbt-api::planning`), the routes answering 501 (one stub file per later owner in
//! [`api`]) and [`errors`]. Later tasks fill the handlers without editing each other's file.

use egret_core::WorkspaceContext;

use crate::change_api::need_to;
use crate::error::DbtApiError;
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_PLAN_READ, DBT_PLAN_WRITE};

pub mod api;
pub mod errors;
pub mod rules;
pub mod store;
pub mod tree;

/// `dbt:read` and `dbt:plan:read`. The `&st, &ctx` form is what `catalog_drift` scans for.
#[allow(clippy::needless_borrow)]
pub async fn need_read(st: &DbtState, ctx: &WorkspaceContext) -> Result<(), DbtApiError> {
    need_to(&st, &ctx, DBT_PLAN_READ, "view plan items").await
}

/// `dbt:read`, `dbt:plan:read` and `dbt:plan:write`: every write route also needs read
/// (spec 9.1). The `&st, &ctx` form is what `catalog_drift` scans for.
#[allow(clippy::needless_borrow)]
pub async fn need_write(st: &DbtState, ctx: &WorkspaceContext) -> Result<(), DbtApiError> {
    need_to(&st, &ctx, DBT_PLAN_READ, "view plan items").await?;
    need_to(&st, &ctx, DBT_PLAN_WRITE, "change plan items").await
}

/// `dbt:read`, `dbt:plan:read` and `dbt:cr:read`: the pull request side of links (operation 23).
#[allow(clippy::needless_borrow)]
pub async fn need_cr_read(st: &DbtState, ctx: &WorkspaceContext) -> Result<(), DbtApiError> {
    need_read(st, ctx).await?;
    need_to(&st, &ctx, DBT_CR_READ, "see linked pull requests").await
}

/// `dbt:read`, `dbt:plan:read`, `dbt:plan:write` and `dbt:cr:read`: linking from either page
/// (operations 21 and 22).
#[allow(clippy::needless_borrow)]
pub async fn need_link(st: &DbtState, ctx: &WorkspaceContext) -> Result<(), DbtApiError> {
    need_write(st, ctx).await?;
    need_to(&st, &ctx, DBT_CR_READ, "link pull requests and issues").await
}
