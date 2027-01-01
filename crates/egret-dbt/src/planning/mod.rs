//! Issues, sub-issues, the board and milestones (slice A10).
//!
//! T1a seeds the permissions and adds these gates; T1b adds the contract: the shapes
//! (`egret-dbt-api::planning`), the routes answering 501 (one stub file per later owner in
//! [`api`]) and [`errors`]. Later tasks fill the handlers without editing each other's file.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egret_core::WorkspaceContext;
use egret_metastore::Db;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::error::DbtApiError;
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_PLAN_READ, DBT_PLAN_WRITE};

pub mod api;
pub mod branches;
pub mod errors;
pub mod labels;
pub mod links;
pub mod mentioning;
pub mod milestones;
pub mod notice_mail;
pub mod notices;
pub mod people;
pub mod read;
pub mod rules;
pub mod search;
pub mod store;
pub mod text;
pub mod tree;

/// Writes an issue (create, update or delete) a minute per person.
pub const ISSUE_WRITES_PER_MINUTE: u32 = 60;
/// Comments a minute per person.
pub const COMMENTS_PER_MINUTE: u32 = 30;
/// Branch lists read from the git host a minute per person.
pub const BRANCH_LISTS_PER_MINUTE: u32 = 60;
/// Reviewer candidate searches a minute per person.
pub const CANDIDATE_SEARCHES_PER_MINUTE: u32 = 60;

const RATE_WINDOW: Duration = Duration::from_secs(60);
/// (workspace, person) pairs remembered by a limiter; a flood of made-up ids cannot grow it.
const LIMITER_CAP: usize = 10_000;

/// (workspace, person) -> (window start, writes in this window).
type Windows = Arc<Mutex<HashMap<(Uuid, Uuid), (Instant, u32)>>>;

/// Counts one person's writes in a minute. Clones share state.
#[derive(Clone)]
pub struct RateLimiter {
    limit: u32,
    windows: Windows,
}

impl RateLimiter {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            windows: Arc::default(),
        }
    }

    /// Counts one write; `false` once this person is over the limit for this window.
    pub fn admit(&self, ws: Uuid, user: Uuid) -> bool {
        let now = Instant::now();
        let key = (ws, user);
        let mut w = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        if w.len() >= LIMITER_CAP && !w.contains_key(&key) {
            w.retain(|_, (t, _)| now.duration_since(*t) < RATE_WINDOW);
            if w.len() >= LIMITER_CAP {
                return false;
            }
        }
        let e = w.entry(key).or_insert((now, 0));
        if now.duration_since(e.0) >= RATE_WINDOW {
            *e = (now, 0);
        }
        e.1 += 1;
        e.1 <= self.limit
    }
}

/// Planning state on [`DbtState`]: the database handle and the per-person write limiters.
#[derive(Clone)]
pub struct Planning {
    pub db: Db,
    pub issue_writes: RateLimiter,
    pub comments: RateLimiter,
    pub branch_lists: RateLimiter,
    pub candidate_searches: RateLimiter,
}

impl Planning {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            issue_writes: RateLimiter::new(ISSUE_WRITES_PER_MINUTE),
            comments: RateLimiter::new(COMMENTS_PER_MINUTE),
            branch_lists: RateLimiter::new(BRANCH_LISTS_PER_MINUTE),
            candidate_searches: RateLimiter::new(CANDIDATE_SEARCHES_PER_MINUTE),
        }
    }
}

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
