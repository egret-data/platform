//! Cancel a window build on the engine (spec S1-10, S0 finding 5).
//!
//! `DELETE /v1/query/{id}` sent while a Trino query is still `QUEUED` is
//! silently dropped. So cancellation first **waits for the query to leave
//! QUEUED**, then sends the DELETE once it is `RUNNING`, then confirms the query
//! reached a terminal state (`FAILED`/`FINISHED`). Sending DELETE while QUEUED
//! and treating the later `RUNNING` poll as success is the race this avoids.
//!
//! Each engine call is bounded by `CancelPolicy::call_timeout`; a timed-out or
//! errored call is retried until the `CancelPolicy::max` deadline, except a 404
//! ([`CancelError::NotFound`], the engine purged the query), which is terminal.

use std::fmt;
use std::time::Duration;

use tokio::time::{sleep, Instant};

/// The engine states that matter to cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryState {
    Queued,
    Running,
    Failed,
    Finished,
}

impl QueryState {
    /// The query has stopped; there is nothing left to cancel.
    pub fn terminal_for_cancel(self) -> bool {
        matches!(self, QueryState::Failed | QueryState::Finished)
    }
}

/// Nothing to cancel, or the engine could not be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelError {
    Engine(String),
    Timeout {
        attempts: u32,
    },
    /// The engine no longer knows the query (HTTP 404, e.g. purged): terminal,
    /// there is nothing left to cancel and retrying cannot change that.
    NotFound,
}

impl fmt::Display for CancelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CancelError::Engine(message) => write!(f, "engine error: {message}"),
            CancelError::Timeout { attempts } => {
                write!(f, "query not cancelled after {attempts} DELETE attempts")
            }
            CancelError::NotFound => write!(f, "query not found on the engine"),
        }
    }
}

impl std::error::Error for CancelError {}

/// The engine operations cancellation needs.
#[async_trait::async_trait]
pub trait QueryControl: Send + Sync {
    async fn query_state(&self, query_id: &str) -> Result<QueryState, CancelError>;
    async fn cancel_query(&self, query_id: &str) -> Result<(), CancelError>;
    /// Fraction 0..=1 of the query's work the engine reports done, or `None`
    /// when it gives no stats (StarRocks, a query it no longer tracks).
    async fn query_progress(&self, _query_id: &str) -> Result<Option<f32>, CancelError> {
        Ok(None)
    }
}

/// Retry cadence, per-call timeout and overall deadline (spec S1-10).
#[derive(Debug, Clone, Copy)]
pub struct CancelPolicy {
    pub interval: Duration,
    pub max: Duration,
    /// Bound on each `query_state`/`cancel_query` call, so a hung coordinator
    /// cannot outlive the overall deadline.
    pub call_timeout: Duration,
}

impl Default for CancelPolicy {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(250),
            max: Duration::from_secs(10),
            call_timeout: Duration::from_secs(2),
        }
    }
}

/// How cancellation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelOutcome {
    /// Successful DELETE calls (one, once the query was RUNNING).
    pub attempts: u32,
    pub state: QueryState,
}

fn pause(policy: CancelPolicy, deadline: Instant) -> Duration {
    policy
        .interval
        .min(deadline.saturating_duration_since(Instant::now()))
}

/// One state read, bounded by the per-call timeout. `Ok(None)` means "retry";
/// `Err(NotFound)` is terminal (the engine purged the query).
async fn state_once(
    control: &dyn QueryControl,
    query_id: &str,
    policy: CancelPolicy,
    deadline: Instant,
) -> Result<Option<QueryState>, CancelError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(None);
    }
    let budget = policy.call_timeout.min(remaining);
    match tokio::time::timeout(budget, control.query_state(query_id)).await {
        Ok(Ok(state)) => Ok(Some(state)),
        Ok(Err(CancelError::NotFound)) => Err(CancelError::NotFound),
        _ => Ok(None),
    }
}

/// One DELETE, bounded by the per-call timeout. `Ok(false)` means "retry";
/// `Err(NotFound)` is terminal.
async fn cancel_once(
    control: &dyn QueryControl,
    query_id: &str,
    policy: CancelPolicy,
    deadline: Instant,
) -> Result<bool, CancelError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(false);
    }
    let budget = policy.call_timeout.min(remaining);
    match tokio::time::timeout(budget, control.cancel_query(query_id)).await {
        Ok(Ok(())) => Ok(true),
        Ok(Err(CancelError::NotFound)) => Err(CancelError::NotFound),
        _ => Ok(false),
    }
}

/// Cancel a window build: wait out `QUEUED`, DELETE once `RUNNING`, confirm a
/// terminal state, all within `policy.max`.
///
/// Callers must map `Err(CancelError::NotFound)` to success ("purged by
/// engine"): the engine no longer knows the query, so there is nothing left to
/// cancel. It is kept as an error here so the caller can tell it apart from a
/// confirmed terminal state.
pub async fn cancel_until_terminal(
    control: &dyn QueryControl,
    query_id: &str,
    policy: CancelPolicy,
) -> Result<CancelOutcome, CancelError> {
    let deadline = Instant::now() + policy.max;
    let mut attempts = 0u32;

    // Phase 1: a DELETE while QUEUED is dropped, so wait for the query to leave
    // QUEUED before sending one.
    let state = loop {
        match state_once(control, query_id, policy, deadline).await? {
            Some(QueryState::Queued) | None => {}
            Some(state) => break state,
        }
        if Instant::now() >= deadline {
            return Err(CancelError::Timeout { attempts });
        }
        sleep(pause(policy, deadline)).await;
    };
    if state.terminal_for_cancel() {
        return Ok(CancelOutcome { attempts, state });
    }

    // Phase 2: the query is RUNNING, so the DELETE takes effect now.
    while !cancel_once(control, query_id, policy, deadline).await? {
        if Instant::now() >= deadline {
            return Err(CancelError::Timeout { attempts });
        }
        sleep(pause(policy, deadline)).await;
    }
    attempts += 1;

    // Phase 3: confirm the query actually stopped.
    loop {
        if let Some(state) = state_once(control, query_id, policy, deadline).await? {
            if state.terminal_for_cancel() {
                return Ok(CancelOutcome { attempts, state });
            }
        }
        if Instant::now() >= deadline {
            return Err(CancelError::Timeout { attempts });
        }
        sleep(pause(policy, deadline)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    use super::*;

    struct FakeEngine {
        states: Mutex<VecDeque<QueryState>>,
        current: Mutex<QueryState>,
        cancel_calls: Mutex<Vec<QueryState>>,
        cancels: AtomicU32,
        state_errors: AtomicU32,
        cancel_errors: AtomicU32,
        hang_state: bool,
        state_not_found: std::sync::atomic::AtomicBool,
        cancel_not_found: std::sync::atomic::AtomicBool,
        state_reads: AtomicU32,
        cancel_attempts: AtomicU32,
    }

    impl FakeEngine {
        fn new(states: &[QueryState]) -> Self {
            Self {
                states: Mutex::new(states.iter().copied().collect()),
                current: Mutex::new(states.first().copied().unwrap_or(QueryState::Queued)),
                cancel_calls: Mutex::new(Vec::new()),
                cancels: AtomicU32::new(0),
                state_errors: AtomicU32::new(0),
                cancel_errors: AtomicU32::new(0),
                hang_state: false,
                state_not_found: std::sync::atomic::AtomicBool::new(false),
                cancel_not_found: std::sync::atomic::AtomicBool::new(false),
                state_reads: AtomicU32::new(0),
                cancel_attempts: AtomicU32::new(0),
            }
        }

        fn with_state_errors(states: &[QueryState], errors: u32) -> Self {
            Self {
                state_errors: AtomicU32::new(errors),
                ..Self::new(states)
            }
        }

        fn with_cancel_errors(states: &[QueryState], errors: u32) -> Self {
            Self {
                cancel_errors: AtomicU32::new(errors),
                ..Self::new(states)
            }
        }

        fn hanging_state() -> Self {
            Self {
                hang_state: true,
                ..Self::new(&[])
            }
        }
    }

    #[async_trait::async_trait]
    impl QueryControl for FakeEngine {
        async fn query_state(&self, _query_id: &str) -> Result<QueryState, CancelError> {
            self.state_reads.fetch_add(1, Ordering::SeqCst);
            if self.hang_state {
                std::future::pending::<()>().await;
            }
            if self.state_not_found.load(Ordering::SeqCst) {
                return Err(CancelError::NotFound);
            }
            if self.state_errors.load(Ordering::SeqCst) > 0 {
                self.state_errors.fetch_sub(1, Ordering::SeqCst);
                return Err(CancelError::Engine("transient state error".to_string()));
            }
            let next = {
                let mut queue = self.states.lock().unwrap();
                queue.pop_front()
            };
            let next = next.unwrap_or(*self.current.lock().unwrap());
            *self.current.lock().unwrap() = next;
            Ok(next)
        }

        async fn cancel_query(&self, _query_id: &str) -> Result<(), CancelError> {
            self.cancel_attempts.fetch_add(1, Ordering::SeqCst);
            if self.cancel_not_found.load(Ordering::SeqCst) {
                return Err(CancelError::NotFound);
            }
            if self.cancel_errors.load(Ordering::SeqCst) > 0 {
                self.cancel_errors.fetch_sub(1, Ordering::SeqCst);
                return Err(CancelError::Engine("transient cancel error".to_string()));
            }
            self.cancels.fetch_add(1, Ordering::SeqCst);
            self.cancel_calls
                .lock()
                .unwrap()
                .push(*self.current.lock().unwrap());
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn deletes_while_running_and_confirms_failure() {
        let engine =
            FakeEngine::new(&[QueryState::Queued, QueryState::Running, QueryState::Failed]);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(
            outcome,
            CancelOutcome {
                attempts: 1,
                state: QueryState::Failed
            }
        );
        assert_eq!(
            *engine.cancel_calls.lock().unwrap(),
            vec![QueryState::Running],
            "the DELETE must be sent while RUNNING, never while QUEUED"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn waits_out_a_queued_query_before_deleting() {
        let engine = FakeEngine::new(&[
            QueryState::Queued,
            QueryState::Queued,
            QueryState::Running,
            QueryState::Failed,
        ]);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(outcome.state, QueryState::Failed);
        assert_eq!(outcome.attempts, 1);
        assert_eq!(
            *engine.cancel_calls.lock().unwrap(),
            vec![QueryState::Running]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_already_finished_query_is_not_deleted() {
        let engine = FakeEngine::new(&[QueryState::Failed]);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(
            outcome,
            CancelOutcome {
                attempts: 0,
                state: QueryState::Failed
            }
        );
        assert_eq!(engine.cancels.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_without_deleting_a_queued_query() {
        let engine = FakeEngine::new(&[]);
        let policy = CancelPolicy {
            interval: Duration::from_millis(250),
            max: Duration::from_secs(1),
            call_timeout: Duration::from_secs(1),
        };
        let result = cancel_until_terminal(&engine, "q1", policy).await;
        assert!(
            matches!(result, Err(CancelError::Timeout { attempts: 0 })),
            "expected Timeout with no DELETE, got {result:?}"
        );
        assert_eq!(engine.cancels.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn transient_state_errors_are_retried() {
        let engine = FakeEngine::with_state_errors(&[QueryState::Running, QueryState::Failed], 2);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(outcome.state, QueryState::Failed);
        assert_eq!(outcome.attempts, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn transient_cancel_errors_are_retried() {
        let engine = FakeEngine::with_cancel_errors(&[QueryState::Running, QueryState::Failed], 2);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(outcome.state, QueryState::Failed);
        assert_eq!(outcome.attempts, 1, "only the successful DELETE counts");
        assert_eq!(engine.cancels.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn hung_calls_are_bounded_by_the_call_timeout() {
        let engine = FakeEngine::hanging_state();
        let policy = CancelPolicy {
            interval: Duration::from_millis(50),
            max: Duration::from_millis(500),
            call_timeout: Duration::from_millis(100),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            cancel_until_terminal(&engine, "q1", policy),
        )
        .await;
        assert!(
            matches!(result, Ok(Err(CancelError::Timeout { .. }))),
            "the inner deadline must fire before the outer one, got {result:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_permanently_unreachable_engine_times_out() {
        let engine = FakeEngine::with_cancel_errors(&[QueryState::Running], u32::MAX);
        let policy = CancelPolicy {
            interval: Duration::from_millis(250),
            max: Duration::from_secs(1),
            call_timeout: Duration::from_millis(100),
        };
        let result = cancel_until_terminal(&engine, "q1", policy).await;
        assert!(
            matches!(result, Err(CancelError::Timeout { attempts: 0 })),
            "expected Timeout, got {result:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_404_on_the_state_read_is_terminal_not_retried() {
        let engine = FakeEngine::new(&[QueryState::Running]);
        engine.state_not_found.store(true, Ordering::SeqCst);
        let started = Instant::now();
        let result = cancel_until_terminal(&engine, "q1", CancelPolicy::default()).await;
        assert_eq!(result, Err(CancelError::NotFound));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "must not retry until the 10 s timeout"
        );
        assert_eq!(engine.state_reads.load(Ordering::SeqCst), 1);
        assert_eq!(engine.cancels.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_404_on_the_delete_is_terminal_not_retried() {
        let engine = FakeEngine::new(&[QueryState::Running]);
        engine.cancel_not_found.store(true, Ordering::SeqCst);
        let started = Instant::now();
        let result = cancel_until_terminal(&engine, "q1", CancelPolicy::default()).await;
        assert_eq!(result, Err(CancelError::NotFound));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(engine.cancel_attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_generic_engine_error_is_still_retried() {
        let engine = FakeEngine::with_state_errors(&[QueryState::Failed], 3);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(outcome.state, QueryState::Failed);
        assert_eq!(engine.state_reads.load(Ordering::SeqCst), 4);
    }
}
