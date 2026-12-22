//! `TrackedQueryPort` — run a statement whose engine query id the caller keeps,
//! so it can later read that query's state and cancel it on the engine.
//!
//! A narrow sibling of [`crate::QueryExecPort`] for one caller: the Sheets
//! boundary-index build, whose `DELETE …/window-build` must stop the engine
//! query (spec S1-10), not merely drop the client. Kept separate so the many
//! `QueryExecPort` implementations and fakes stay unchanged.
//!
//! `execute_tracked` carries every obligation of
//! [`crate::QueryExecPort::execute_as_with_params`]: `database_id` must belong to
//! `ws` (else `NotFound`), the statement runs as `principal`, and errors keep the
//! same by-variant meaning. `query_state` and `cancel_query` act only on queries
//! this port started and still tracks, on the same connection identity that ran
//! them: an id it did not start reads as [`EngineQueryState::Finished`] and a
//! cancel of it is a no-op, so an id cannot be used to reach someone else's
//! query.

use uuid::Uuid;

use crate::{Limits, Param, TabularResult};

/// The engine states cancellation distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineQueryState {
    /// Not yet dispatched; a cancel sent now may be dropped by the engine.
    Queued,
    Running,
    Finished,
    Failed,
}

#[async_trait::async_trait]
pub trait TrackedQueryPort: Send + Sync {
    /// Run `sql` as `principal` with `params` bound, calling `started` with the
    /// engine query id as soon as the engine names it.
    #[allow(clippy::too_many_arguments)]
    async fn execute_tracked(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
        started: &(dyn Fn(String) + Send + Sync),
    ) -> Result<TabularResult, egret_core::Error>;

    /// State of a query this port is running; `Finished` when it no longer tracks it.
    async fn query_state(&self, query_id: &str) -> Result<EngineQueryState, egret_core::Error>;

    /// Fraction 0..=1 of the query's work the engine reports done (Trino
    /// `completedSplits / totalSplits`), as the connection identity that ran it.
    /// `None` when the engine gives no stats or the port no longer tracks the
    /// query; default for ports without stats.
    async fn query_progress(&self, _query_id: &str) -> Result<Option<f32>, egret_core::Error> {
        Ok(None)
    }

    /// Ask the engine to cancel a query this port is running; a no-op otherwise.
    async fn cancel_query(&self, query_id: &str) -> Result<(), egret_core::Error>;
}
