//! Real build progress for the boundary-index build (`202 window_building`).
//!
//! While a tracked build runs, [`poll_progress`] reads the engine's own work
//! counters (`completedSplits / totalSplits` on Trino) through
//! [`QueryControl::query_progress`] and folds them into the build's shared
//! progress cell. One poller exists per build, not per waiter, so every waiter
//! on /window, /summary and /edge shares the same reads: at most one stats call
//! per [`POLL_EVERY`], never overlapping. The cell only moves up and stays below
//! 100 until the build itself finishes, so a client never sees progress go
//! backwards or reach 100 before the index is ready. An engine with no stats
//! leaves the cell at 0.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::cancel::QueryControl;

/// Minimum spacing between stats calls for one build.
pub const POLL_EVERY: Duration = Duration::from_secs(1);
/// Bound on one stats call, so a hung coordinator cannot stall the poller.
pub const POLL_TIMEOUT: Duration = Duration::from_secs(2);
/// The poller never reports 100: only a finished build does.
pub const MAX_WHILE_RUNNING: u8 = 99;

/// Fold an engine fraction into `cell` as a percentage: monotonic, capped.
pub fn fold(cell: &AtomicU8, fraction: f32) {
    let pct = if fraction.is_nan() {
        0
    } else {
        (fraction.clamp(0.0, 1.0) * 100.0).floor() as u8
    };
    cell.fetch_max(pct.min(MAX_WHILE_RUNNING), Ordering::Relaxed);
}

/// Poll `control` for the progress of the query named in `query_id` once it is
/// known, forever; the caller drops this future when the build ends.
pub async fn poll_progress(
    control: &dyn QueryControl,
    query_id: &Mutex<Option<String>>,
    cell: &AtomicU8,
) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + POLL_EVERY, POLL_EVERY);
    // A slow call delays the next one; ticks are never replayed in a burst.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let id = query_id.lock().expect("build run poisoned").clone();
        let Some(id) = id else { continue };
        if let Ok(Ok(Some(fraction))) =
            tokio::time::timeout(POLL_TIMEOUT, control.query_progress(&id)).await
        {
            fold(cell, fraction);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancel::{CancelError, QueryControl, QueryState};
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use tokio::time::{advance, Instant};

    /// Fake engine: answers `query_progress` from a script, counts calls.
    struct Fake {
        script: Mutex<VecDeque<Result<Option<f32>, CancelError>>>,
        calls: AtomicUsize,
        times: Mutex<Vec<Instant>>,
    }

    impl Fake {
        fn new(script: Vec<Result<Option<f32>, CancelError>>) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(script.into()),
                calls: AtomicUsize::new(0),
                times: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait::async_trait]
    impl QueryControl for Fake {
        async fn query_state(&self, _id: &str) -> Result<QueryState, CancelError> {
            Ok(QueryState::Running)
        }
        async fn cancel_query(&self, _id: &str) -> Result<(), CancelError> {
            Ok(())
        }
        async fn query_progress(&self, _id: &str) -> Result<Option<f32>, CancelError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.times.lock().unwrap().push(Instant::now());
            self.script.lock().unwrap().pop_front().unwrap_or(Ok(None))
        }
    }

    fn spawn_poller(
        fake: &Arc<Fake>,
        id: Option<&str>,
    ) -> (
        Arc<AtomicU8>,
        Arc<Mutex<Option<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let cell = Arc::new(AtomicU8::new(0));
        let qid = Arc::new(Mutex::new(id.map(String::from)));
        let h = {
            let (f, q, c) = (Arc::clone(fake), Arc::clone(&qid), Arc::clone(&cell));
            tokio::spawn(async move { poll_progress(&*f, &q, &c).await })
        };
        (cell, qid, h)
    }

    /// Let the poller run for `secs` of virtual time, one second at a time.
    async fn run_for(secs: u64) {
        for _ in 0..secs {
            tokio::task::yield_now().await;
            advance(Duration::from_secs(1)).await;
        }
        tokio::task::yield_now().await;
    }

    #[tokio::test(start_paused = true)]
    async fn progress_follows_the_engine_fraction() {
        let fake = Fake::new(vec![Ok(Some(0.25)), Ok(Some(0.5)), Ok(Some(0.75))]);
        let (cell, _q, h) = spawn_poller(&fake, Some("q1"));
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), 25);
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), 50);
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), 75);
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn progress_never_goes_backwards() {
        let fake = Fake::new(vec![Ok(Some(0.6)), Ok(Some(0.2)), Ok(None), Ok(Some(0.7))]);
        let (cell, _q, h) = spawn_poller(&fake, Some("q1"));
        let mut seen = Vec::new();
        for _ in 0..4 {
            run_for(1).await;
            seen.push(cell.load(Ordering::SeqCst));
        }
        assert_eq!(seen, vec![60, 60, 60, 70]);
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn polls_at_most_once_per_second() {
        let fake = Fake::new(vec![]);
        let (_cell, _q, h) = spawn_poller(&fake, Some("q1"));
        // Fine-grained virtual time, so a poller without a rate limit shows.
        for _ in 0..100 {
            tokio::task::yield_now().await;
            advance(Duration::from_millis(100)).await;
        }
        tokio::task::yield_now().await;
        let calls = fake.calls.load(Ordering::SeqCst);
        assert!((9..=11).contains(&calls), "calls = {calls}");
        let times = fake.times.lock().unwrap().clone();
        for w in times.windows(2) {
            assert!(
                w[1] - w[0] >= Duration::from_secs(1),
                "gap {:?}",
                w[1] - w[0]
            );
        }
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn stays_zero_when_the_engine_gives_no_stats_or_errors() {
        let fake = Fake::new(vec![
            Ok(None),
            Err(CancelError::Engine("boom".into())),
            Ok(None),
        ]);
        let (cell, _q, h) = spawn_poller(&fake, Some("q1"));
        run_for(3).await;
        assert_eq!(cell.load(Ordering::SeqCst), 0);
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn never_reaches_100_before_the_build_finishes() {
        let fake = Fake::new(vec![Ok(Some(1.0))]);
        let (cell, _q, h) = spawn_poller(&fake, Some("q1"));
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), MAX_WHILE_RUNNING);
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn out_of_range_fractions_are_clamped() {
        let fake = Fake::new(vec![Ok(Some(-3.0)), Ok(Some(f32::NAN)), Ok(Some(7.0))]);
        let (cell, _q, h) = spawn_poller(&fake, Some("q1"));
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), 0);
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), 0);
        run_for(1).await;
        assert_eq!(cell.load(Ordering::SeqCst), MAX_WHILE_RUNNING);
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn no_stats_call_before_the_query_id_is_known() {
        let fake = Fake::new(vec![Ok(Some(0.4))]);
        let (cell, qid, h) = spawn_poller(&fake, None);
        run_for(3).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        *qid.lock().unwrap() = Some("q1".into());
        run_for(2).await;
        assert_eq!(cell.load(Ordering::SeqCst), 40);
        h.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_stats_call_does_not_stall_or_stack_polls() {
        struct Hung(AtomicUsize);
        #[async_trait::async_trait]
        impl QueryControl for Hung {
            async fn query_state(&self, _: &str) -> Result<QueryState, CancelError> {
                Ok(QueryState::Running)
            }
            async fn cancel_query(&self, _: &str) -> Result<(), CancelError> {
                Ok(())
            }
            async fn query_progress(&self, _: &str) -> Result<Option<f32>, CancelError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                std::future::pending().await
            }
        }
        let hung = Arc::new(Hung(AtomicUsize::new(0)));
        let cell = Arc::new(AtomicU8::new(0));
        let qid = Arc::new(Mutex::new(Some("q1".to_string())));
        let h = {
            let (f, q, c) = (Arc::clone(&hung), Arc::clone(&qid), Arc::clone(&cell));
            tokio::spawn(async move { poll_progress(&*f, &q, &c).await })
        };
        run_for(10).await;
        // Each hung call is cut at POLL_TIMEOUT (2s): at most ~5 calls in 10s.
        let n = hung.0.load(Ordering::SeqCst);
        assert!((3..=6).contains(&n), "calls = {n}");
        h.abort();
    }
}
