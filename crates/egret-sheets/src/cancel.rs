//! Cancel a window build on the engine (spec S1-10, S0 finding 5).
//!
//! `DELETE /v1/query/{id}` sent while a Trino query is still `QUEUED` is
//! silently dropped. So cancellation is retried every 250 ms until the query is
//! `RUNNING` (the DELETE now takes effect) or `FAILED` (already finished),
//! bounded by a 10 s deadline.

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
    /// A DELETE has taken effect or there is nothing left to cancel.
    pub fn terminal_for_cancel(self) -> bool {
        matches!(
            self,
            QueryState::Running | QueryState::Failed | QueryState::Finished
        )
    }
}

/// Nothing to cancel, or the engine could not be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelError {
    Engine(String),
    Timeout { attempts: u32 },
}

impl fmt::Display for CancelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CancelError::Engine(message) => write!(f, "engine error: {message}"),
            CancelError::Timeout { attempts } => {
                write!(f, "query still QUEUED after {attempts} cancel attempts")
            }
        }
    }
}

impl std::error::Error for CancelError {}

/// The engine operations cancellation needs.
#[async_trait::async_trait]
pub trait QueryControl: Send + Sync {
    async fn query_state(&self, query_id: &str) -> Result<QueryState, CancelError>;
    async fn cancel_query(&self, query_id: &str) -> Result<(), CancelError>;
}

/// Retry cadence and deadline (spec S1-10).
#[derive(Debug, Clone, Copy)]
pub struct CancelPolicy {
    pub interval: Duration,
    pub max: Duration,
}

impl Default for CancelPolicy {
    fn default() -> Self {
        Self {
            interval: Duration::from_millis(250),
            max: Duration::from_secs(10),
        }
    }
}

/// How cancellation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelOutcome {
    pub attempts: u32,
    pub state: QueryState,
}

/// Send `DELETE`, then retry until the query is `RUNNING`/`FAILED`/`FINISHED`
/// or `policy.max` elapses.
pub async fn cancel_until_terminal(
    control: &dyn QueryControl,
    query_id: &str,
    policy: CancelPolicy,
) -> Result<CancelOutcome, CancelError> {
    let deadline = Instant::now() + policy.max;
    let mut attempts = 0u32;
    loop {
        control.cancel_query(query_id).await?;
        attempts += 1;
        let state = control.query_state(query_id).await?;
        if state.terminal_for_cancel() {
            return Ok(CancelOutcome { attempts, state });
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(CancelError::Timeout { attempts });
        }
        sleep((deadline - now).min(policy.interval)).await;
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
        cancels: AtomicU32,
        fail_cancel: bool,
    }

    impl FakeEngine {
        fn new(states: &[QueryState]) -> Self {
            Self {
                states: Mutex::new(states.iter().copied().collect()),
                cancels: AtomicU32::new(0),
                fail_cancel: false,
            }
        }

        fn failing() -> Self {
            Self {
                states: Mutex::new(VecDeque::new()),
                cancels: AtomicU32::new(0),
                fail_cancel: true,
            }
        }
    }

    #[async_trait::async_trait]
    impl QueryControl for FakeEngine {
        async fn query_state(&self, _query_id: &str) -> Result<QueryState, CancelError> {
            let mut queue = self.states.lock().unwrap();
            Ok(queue
                .pop_front()
                .unwrap_or_else(|| *queue.back().unwrap_or(&QueryState::Queued)))
        }

        async fn cancel_query(&self, _query_id: &str) -> Result<(), CancelError> {
            self.cancels.fetch_add(1, Ordering::SeqCst);
            if self.fail_cancel {
                Err(CancelError::Engine("coordinator unreachable".to_string()))
            } else {
                Ok(())
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retries_a_dropped_cancel_until_the_query_is_running() {
        let engine =
            FakeEngine::new(&[QueryState::Queued, QueryState::Queued, QueryState::Running]);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(
            outcome,
            CancelOutcome {
                attempts: 3,
                state: QueryState::Running
            }
        );
        assert_eq!(engine.cancels.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn stops_when_the_query_has_already_failed() {
        let engine = FakeEngine::new(&[QueryState::Queued, QueryState::Failed]);
        let outcome = cancel_until_terminal(&engine, "q1", CancelPolicy::default())
            .await
            .unwrap();
        assert_eq!(outcome.state, QueryState::Failed);
        assert_eq!(outcome.attempts, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_against_a_permanently_queued_query() {
        let engine = FakeEngine::new(&[]);
        let policy = CancelPolicy {
            interval: Duration::from_millis(250),
            max: Duration::from_secs(1),
        };
        let result = cancel_until_terminal(&engine, "q1", policy).await;
        match result {
            Err(CancelError::Timeout { attempts }) => assert!(attempts >= 2),
            other => panic!("expected Timeout, got {other:?}"),
        }
        assert!(engine.cancels.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_engine_error_propagates() {
        let engine = FakeEngine::failing();
        let result = cancel_until_terminal(&engine, "q1", CancelPolicy::default()).await;
        assert_eq!(
            result,
            Err(CancelError::Engine("coordinator unreachable".to_string()))
        );
    }
}
