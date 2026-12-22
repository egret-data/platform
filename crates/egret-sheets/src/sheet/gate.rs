//! Caps on sheet-tab evaluation (S2 spec §4.4). IronCalc cannot be cancelled: a request that
//! runs over the time cap answers 503 but its blocking thread runs on. So every model build or
//! evaluation needs a permit, one per workbook and a few for the whole server, and the thread
//! holds them until it really ends. A request that cannot get its permits within the time cap
//! fails fast with the same 503, so abandoned work can never pile up more threads than the cap.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use uuid::Uuid;

/// Model builds and evaluations the server runs at once by default: half the CPUs, 1 to 4.
pub fn default_global_cap() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get() / 2)
        .unwrap_or(1)
        .clamp(1, 4)
}

/// Why a gated run did not produce a value.
#[derive(Debug)]
pub enum GateError {
    /// No permit within the time cap, or the work ran past it (503 `sheet_eval_timeout`).
    Timeout,
    /// The blocking thread panicked or was cancelled.
    Join(tokio::task::JoinError),
}

pub struct EvalGate {
    global: Arc<Semaphore>,
    cap: usize,
    workbooks: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
}

impl Default for EvalGate {
    fn default() -> Self {
        Self::new(default_global_cap())
    }
}

/// Permits of one run: the workbook's and one global. Dropped when the blocking thread ends.
pub struct Permits {
    gate: Arc<EvalGate>,
    workbook: Uuid,
    wb: Option<OwnedSemaphorePermit>,
    _global: OwnedSemaphorePermit,
}

impl Drop for Permits {
    fn drop(&mut self) {
        let mut map = self.gate.lock();
        drop(self.wb.take());
        // Forget the workbook's semaphore once nobody holds or waits for it.
        if let Some(sem) = map.get(&self.workbook) {
            if Arc::strong_count(sem) == 1 {
                map.remove(&self.workbook);
            }
        }
    }
}

impl EvalGate {
    pub fn new(global_cap: usize) -> Self {
        let cap = global_cap.max(1);
        Self {
            global: Arc::new(Semaphore::new(cap)),
            cap,
            workbooks: Mutex::new(HashMap::new()),
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<Semaphore>>> {
        self.workbooks.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Global permits not held right now.
    pub fn available(&self) -> usize {
        self.global.available_permits()
    }

    /// Workbooks with a semaphore in the map (held or waited for).
    pub fn tracked_workbooks(&self) -> usize {
        self.lock().len()
    }

    /// Wait until `deadline` for the workbook's permit, then a global one.
    pub async fn acquire(
        self: &Arc<Self>,
        workbook: Uuid,
        deadline: Instant,
    ) -> Result<Permits, GateError> {
        let sem = self
            .lock()
            .entry(workbook)
            .or_insert_with(|| Arc::new(Semaphore::new(1)))
            .clone();
        let global = self.global.clone();
        let got = tokio::time::timeout_at(deadline, async move {
            let wb = sem.acquire_owned().await.ok()?;
            let g = global.acquire_owned().await.ok()?;
            Some((wb, g))
        })
        .await;
        match got {
            Ok(Some((wb, g))) => Ok(Permits {
                gate: self.clone(),
                workbook,
                wb: Some(wb),
                _global: g,
            }),
            _ => {
                // Timed out waiting: drop our interest in the workbook's semaphore.
                let mut map = self.lock();
                if map
                    .get(&workbook)
                    .is_some_and(|s| Arc::strong_count(s) == 1)
                {
                    map.remove(&workbook);
                }
                Err(GateError::Timeout)
            }
        }
    }

    /// Run `job` on a blocking thread holding `permits` until the thread ends, answering by
    /// `deadline`. Past it the thread runs on (IronCalc cannot stop) with its permits.
    pub async fn run_blocking<T, F>(
        permits: Permits,
        deadline: Instant,
        job: F,
    ) -> Result<T, GateError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let task = tokio::task::spawn_blocking(move || {
            let _held = permits;
            job()
        });
        match tokio::time::timeout_at(deadline, task).await {
            Err(_) => Err(GateError::Timeout),
            Ok(Err(e)) => Err(GateError::Join(e)),
            Ok(Ok(v)) => Ok(v),
        }
    }

    /// [`Self::acquire`] then [`Self::run_blocking`] within `budget`.
    pub async fn run<T, F>(
        self: &Arc<Self>,
        workbook: Uuid,
        budget: std::time::Duration,
        job: F,
    ) -> Result<T, GateError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let deadline = Instant::now() + budget;
        let permits = self.acquire(workbook, deadline).await?;
        Self::run_blocking(permits, deadline, job).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[derive(Default)]
    struct Load {
        now: AtomicUsize,
        max: AtomicUsize,
    }

    impl Load {
        fn work(&self, ms: u64) {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(ms));
            self.now.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_heavy_runs_never_exceed_the_global_cap() {
        let gate = Arc::new(EvalGate::new(2));
        let load = Arc::new(Load::default());
        let mut handles = Vec::new();
        for i in 0..8u128 {
            let (gate, load) = (gate.clone(), load.clone());
            handles.push(tokio::spawn(async move {
                gate.run(Uuid::from_u128(i), Duration::from_secs(5), move || {
                    load.work(60)
                })
                .await
            }));
        }
        for h in handles {
            h.await.unwrap().expect("every run fits the budget");
        }
        assert_eq!(
            load.max.load(Ordering::SeqCst),
            2,
            "the cap is reached, never passed"
        );
        assert_eq!(gate.available(), 2);
        assert_eq!(gate.tracked_workbooks(), 0, "no semaphore is left behind");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_workbook_runs_one_at_a_time() {
        let gate = Arc::new(EvalGate::new(4));
        let load = Arc::new(Load::default());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let (gate, load) = (gate.clone(), load.clone());
            handles.push(tokio::spawn(async move {
                gate.run(Uuid::from_u128(7), Duration::from_secs(5), move || {
                    load.work(40)
                })
                .await
            }));
        }
        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(load.max.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_abandoned_run_keeps_its_permits_until_its_thread_ends() {
        let gate = Arc::new(EvalGate::new(1));
        let load = Arc::new(Load::default());
        let l = load.clone();
        // Runs 600 ms against a 50 ms budget: the caller gets Timeout, the thread runs on.
        let r = gate
            .run(Uuid::from_u128(1), Duration::from_millis(50), move || {
                l.work(600)
            })
            .await;
        assert!(matches!(r, Err(GateError::Timeout)));
        assert_eq!(
            gate.available(),
            0,
            "the abandoned thread still holds the permit"
        );
        // Repeated requests fail fast instead of starting more threads.
        for i in 2..6u128 {
            let l = load.clone();
            let started = std::time::Instant::now();
            let r = gate
                .run(Uuid::from_u128(i), Duration::from_millis(50), move || {
                    l.work(1)
                })
                .await;
            assert!(matches!(r, Err(GateError::Timeout)));
            assert!(started.elapsed() < Duration::from_millis(400));
        }
        assert_eq!(
            load.max.load(Ordering::SeqCst),
            1,
            "never two threads at once"
        );
        // Once the thread ends the permit comes back and work runs again.
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(gate.available(), 1);
        let l = load.clone();
        gate.run(Uuid::from_u128(9), Duration::from_secs(1), move || {
            l.work(1)
        })
        .await
        .unwrap();
    }

    #[test]
    fn the_default_cap_is_between_one_and_four() {
        let n = default_global_cap();
        assert!((1..=4).contains(&n), "{n}");
    }
}
