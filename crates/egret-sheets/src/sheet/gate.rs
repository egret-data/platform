//! Caps on sheet-tab evaluation (S2 spec §4.4). IronCalc cannot be cancelled: a request that
//! runs over the time cap answers 503 but its blocking thread runs on. So every model build or
//! evaluation needs permits: one per workbook, one of its workspace's share (half the pool, at
//! least one) and one of a few for the whole server, and the thread holds them until it really
//! ends. A request that cannot get its permits within the time cap fails fast with the same 503,
//! so abandoned work can never pile up more threads than the cap, and one workspace's abandoned
//! work can never take the whole pool from the others.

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

/// A semaphore the gate keeps per key: one permit per workbook, a share of the pool per
/// workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Workbook(Uuid),
    Workspace(Uuid),
}

pub struct EvalGate {
    global: Arc<Semaphore>,
    cap: usize,
    lanes: Mutex<HashMap<Lane, Arc<Semaphore>>>,
}

impl Default for EvalGate {
    fn default() -> Self {
        Self::new(default_global_cap())
    }
}

/// Permits of one run: the workbook's, one of its workspace's share and one global. Dropped
/// when the blocking thread ends.
pub struct Permits {
    gate: Arc<EvalGate>,
    held: Vec<(Lane, OwnedSemaphorePermit)>,
    _global: OwnedSemaphorePermit,
}

impl Drop for Permits {
    fn drop(&mut self) {
        let mut map = self.gate.lock();
        for (lane, permit) in self.held.drain(..) {
            drop(permit);
            EvalGate::forget_if_idle(&mut map, lane);
        }
    }
}

impl EvalGate {
    pub fn new(global_cap: usize) -> Self {
        let cap = global_cap.max(1);
        Self {
            global: Arc::new(Semaphore::new(cap)),
            cap,
            lanes: Mutex::new(HashMap::new()),
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Permits one workspace may hold at once: half the pool, at least one. Abandoned runs keep
    /// theirs, so one workspace can never take the whole pool from the others.
    pub fn workspace_cap(&self) -> usize {
        (self.cap / 2).max(1)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Lane, Arc<Semaphore>>> {
        self.lanes.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Forget a lane's semaphore once nobody holds or waits for it.
    fn forget_if_idle(map: &mut HashMap<Lane, Arc<Semaphore>>, lane: Lane) {
        if map.get(&lane).is_some_and(|s| Arc::strong_count(s) == 1) {
            map.remove(&lane);
        }
    }

    fn lane(&self, lane: Lane) -> Arc<Semaphore> {
        let permits = match lane {
            Lane::Workbook(_) => 1,
            Lane::Workspace(_) => self.workspace_cap(),
        };
        self.lock()
            .entry(lane)
            .or_insert_with(|| Arc::new(Semaphore::new(permits)))
            .clone()
    }

    /// Global permits not held right now.
    pub fn available(&self) -> usize {
        self.global.available_permits()
    }

    /// Semaphores in the map (held or waited for).
    pub fn tracked(&self) -> usize {
        self.lock().len()
    }

    /// Wait until `deadline` for the workbook's permit, then one of the workspace's share, then
    /// a global one (always in that order, so waiters never deadlock).
    pub async fn acquire(
        self: &Arc<Self>,
        workspace: Uuid,
        workbook: Uuid,
        deadline: Instant,
    ) -> Result<Permits, GateError> {
        let lanes = [Lane::Workbook(workbook), Lane::Workspace(workspace)];
        let sems = lanes.map(|l| self.lane(l));
        let global = self.global.clone();
        let got = tokio::time::timeout_at(deadline, async move {
            let [wb, ws] = sems;
            let wb = wb.acquire_owned().await.ok()?;
            let ws = ws.acquire_owned().await.ok()?;
            let g = global.acquire_owned().await.ok()?;
            Some((wb, ws, g))
        })
        .await;
        match got {
            Ok(Some((wb, ws, g))) => Ok(Permits {
                gate: self.clone(),
                held: vec![(lanes[0], wb), (lanes[1], ws)],
                _global: g,
            }),
            _ => {
                // Timed out waiting: drop our interest in the lanes' semaphores.
                let mut map = self.lock();
                for lane in lanes {
                    Self::forget_if_idle(&mut map, lane);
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
        workspace: Uuid,
        workbook: Uuid,
        budget: std::time::Duration,
        job: F,
    ) -> Result<T, GateError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let deadline = Instant::now() + budget;
        let permits = self.acquire(workspace, workbook, deadline).await?;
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
        /// [`Load::hold`] ends once this is true.
        released: Mutex<bool>,
        bell: std::sync::Condvar,
    }

    /// Ends a wait that never comes true. No test needs it to pass in less.
    const STUCK: Duration = Duration::from_secs(60);

    impl Load {
        /// Work that lasts until [`Self::release`], however slow the machine is.
        fn hold(&self) {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(n, Ordering::SeqCst);
            let released = self.released.lock().unwrap();
            drop(self.bell.wait_timeout_while(released, STUCK, |r| !*r));
            self.now.fetch_sub(1, Ordering::SeqCst);
        }

        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.bell.notify_all();
        }

        fn work(&self, ms: u64) {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(ms));
            self.now.fetch_sub(1, Ordering::SeqCst);
        }
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let all = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(STUCK, all).await.expect(what);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_heavy_runs_never_exceed_the_global_cap() {
        let gate = Arc::new(EvalGate::new(2));
        let load = Arc::new(Load::default());
        let mut handles = Vec::new();
        for i in 0..8u128 {
            let (gate, load) = (gate.clone(), load.clone());
            handles.push(tokio::spawn(async move {
                gate.run(
                    Uuid::from_u128(i),
                    Uuid::from_u128(i),
                    Duration::from_secs(5),
                    move || load.work(60),
                )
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
        assert_eq!(gate.tracked(), 0, "no semaphore is left behind");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_workbook_runs_one_at_a_time() {
        let gate = Arc::new(EvalGate::new(4));
        let load = Arc::new(Load::default());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let (gate, load) = (gate.clone(), load.clone());
            handles.push(tokio::spawn(async move {
                gate.run(
                    Uuid::from_u128(7),
                    Uuid::from_u128(7),
                    Duration::from_secs(5),
                    move || load.work(40),
                )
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
        // Runs past its 50 ms budget: the caller gets Timeout, the thread runs on.
        let r = gate
            .run(
                Uuid::from_u128(1),
                Uuid::from_u128(1),
                Duration::from_millis(50),
                move || l.hold(),
            )
            .await;
        assert!(matches!(r, Err(GateError::Timeout)));
        until("the thread runs", || load.now.load(Ordering::SeqCst) == 1).await;
        assert_eq!(
            gate.available(),
            0,
            "the abandoned thread still holds the permit"
        );
        // Repeated requests fail at their budget, while the thread still runs, instead of waiting
        // for it or starting more threads.
        for i in 2..6u128 {
            let l = load.clone();
            let r = gate
                .run(
                    Uuid::from_u128(i),
                    Uuid::from_u128(i),
                    Duration::from_millis(50),
                    move || l.work(1),
                )
                .await;
            assert!(matches!(r, Err(GateError::Timeout)));
            assert_eq!(load.now.load(Ordering::SeqCst), 1, "it still runs");
        }
        assert_eq!(
            load.max.load(Ordering::SeqCst),
            1,
            "never two threads at once"
        );
        // Once the thread ends the permit comes back and work runs again.
        load.release();
        until("the permit is back", || gate.available() == 1).await;
        let l = load.clone();
        gate.run(Uuid::from_u128(9), Uuid::from_u128(9), STUCK, move || {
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_workspace_holding_its_share_does_not_block_another() {
        let gate = Arc::new(EvalGate::new(4));
        assert_eq!(gate.workspace_cap(), 2, "half the global permits");
        let (a, b) = (Uuid::from_u128(0xA), Uuid::from_u128(0xB));
        let load = Arc::new(Load::default());
        // Workspace A abandons runs on four workbooks: only its share keeps running.
        for wb in 1..=4u128 {
            let l = load.clone();
            let r = gate
                .run(
                    a,
                    Uuid::from_u128(wb),
                    Duration::from_millis(50),
                    move || l.hold(),
                )
                .await;
            assert!(matches!(r, Err(GateError::Timeout)), "workbook {wb}");
        }
        until("A's threads run", || load.now.load(Ordering::SeqCst) == 2).await;
        assert_eq!(
            load.max.load(Ordering::SeqCst),
            2,
            "A never passes its share"
        );
        assert_eq!(gate.available(), 2, "half the pool is left for others");
        // Workspace B still gets a permit, twice over, while A's threads hold theirs.
        for wb in 10..12u128 {
            gate.run(b, Uuid::from_u128(wb), Duration::from_secs(30), || ())
                .await
                .expect("B is not starved by A");
        }
        assert_eq!(load.now.load(Ordering::SeqCst), 2, "A's threads still run");
        // Once A's threads end, its permits and map entries are gone.
        load.release();
        until("A's permits are back", || gate.available() == 4).await;
        until("A's entries are gone", || gate.tracked() == 0).await;
        assert_eq!(gate.tracked(), 0, "no semaphore is left behind");
    }

    #[test]
    fn the_workspace_share_is_half_the_pool_and_at_least_one() {
        for (cap, share) in [(1, 1), (2, 1), (3, 1), (4, 2), (8, 4)] {
            assert_eq!(EvalGate::new(cap).workspace_cap(), share, "cap {cap}");
        }
    }
}
