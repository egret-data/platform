//! The refresh runner loop (Airflow A1 Task 3). DB-gated, serialized on one shared database
//! because `claim_due` sees every workspace's due rows.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_analytics_api::SheetRefreshFlowPort;
use egret_analytics_api::{AfterRun, RefreshOutcome, ScheduledRun, SheetRefreshPort};
use egret_automation::sheet_refresh::runner::{spawn, tick_once, RunnerOptions};
use egret_automation::sheet_refresh::store::{claim_due, release};
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_metastore::Db;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fx {
    db: Db,
    ws: Uuid,
    user: Uuid,
    scheduler: SheetRefreshScheduler,
}

async fn setup() -> Option<Fx> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 12).await.expect("connect");
    db.migrate().await.expect("migrate");
    sqlx::query("DELETE FROM automation.sheet_refreshes")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM automation.schedules")
        .execute(&db.pool)
        .await
        .unwrap();
    let user: Uuid =
        sqlx::query_scalar("INSERT INTO users (email, provider) VALUES ($1, 'local') RETURNING id")
            .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by) VALUES ($1, 't', $2) RETURNING id",
    )
    .bind(format!("w-{}", Uuid::new_v4().simple()))
    .bind(user)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    Some(Fx {
        scheduler: SheetRefreshScheduler::new(db.clone()),
        db,
        ws,
        user,
    })
}

async fn mk_workbook(db: &Db, ws: Uuid, user: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(ws)
    .bind(format!("wb {}", id.simple()))
    .bind(user)
    .execute(&db.pool)
    .await
    .unwrap();
    id
}

impl Fx {
    async fn scheduled(&self, cron: &str, tz: &str) -> Uuid {
        let wb = mk_workbook(&self.db, self.ws, self.user).await;
        self.scheduler
            .sync(egret_analytics_api::RefreshFlowSpec {
                workspace: self.ws,
                workbook: wb,
                cron: cron.into(),
                timezone: tz.into(),
                enabled: true,
                by: self.user,
            })
            .await
            .unwrap();
        wb
    }

    async fn due_ago(&self, wb: Uuid, secs: i64) {
        sqlx::query(
            "UPDATE automation.sheet_refreshes \
                SET next_run_at = now() - make_interval(secs => $2) \
              WHERE workbook_id = $1",
        )
        .bind(wb)
        .bind(secs as f64)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }

    async fn row(&self, wb: Uuid) -> Row {
        type RowT = (
            bool,
            Option<chrono::DateTime<chrono::Utc>>,
            i16,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<Uuid>,
            i16,
        );
        let r: RowT = sqlx::query_as(
            "SELECT enabled, next_run_at, attempt, retry_at, claim_token, reclaims \
               FROM automation.sheet_refreshes WHERE workbook_id = $1",
        )
        .bind(wb)
        .fetch_one(&self.db.pool)
        .await
        .unwrap();
        Row {
            enabled: r.0,
            next_run_at: r.1,
            attempt: r.2,
            retry_at: r.3,
            claim_token: r.4,
            reclaims: r.5,
        }
    }
}

#[derive(Debug)]
struct Row {
    enabled: bool,
    next_run_at: Option<chrono::DateTime<chrono::Utc>>,
    attempt: i16,
    retry_at: Option<chrono::DateTime<chrono::Utc>>,
    claim_token: Option<Uuid>,
    reclaims: i16,
}

struct FakeInner {
    calls: Mutex<Vec<Uuid>>,
    details: Mutex<Vec<(Uuid, chrono::DateTime<chrono::Utc>, u8)>>,
    ended: Mutex<Vec<Uuid>>,
    delay_of: Mutex<Box<dyn Fn(Uuid) -> Duration + Send + Sync>>,
    panic_on: Mutex<Option<Uuid>>,
    fail_on: Mutex<Option<Uuid>>,
    drop_flag: Mutex<Option<Arc<AtomicBool>>>,
    /// A run waits here before it ends, if set.
    gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

#[derive(Clone)]
struct FakePort(Arc<FakeInner>);

fn fake() -> FakePort {
    FakePort(Arc::new(FakeInner {
        calls: Mutex::new(Vec::new()),
        details: Mutex::new(Vec::new()),
        ended: Mutex::new(Vec::new()),
        delay_of: Mutex::new(Box::new(|_| Duration::ZERO)),
        panic_on: Mutex::new(None),
        fail_on: Mutex::new(None),
        drop_flag: Mutex::new(None),
        gate: Mutex::new(None),
    }))
}

struct DropGuard(Arc<AtomicBool>);
impl Drop for DropGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl FakePort {
    fn delay(&self, d: Duration) {
        *self.0.delay_of.lock().unwrap() = Box::new(move |_| d);
    }
    fn delay_of(&self, f: impl Fn(Uuid) -> Duration + Send + Sync + 'static) {
        *self.0.delay_of.lock().unwrap() = Box::new(f);
    }
    fn panic_on(&self, wb: Uuid) {
        *self.0.panic_on.lock().unwrap() = Some(wb);
    }
    fn fail_on(&self, wb: Uuid) {
        *self.0.fail_on.lock().unwrap() = Some(wb);
    }
    fn drop_flag(&self, flag: Arc<AtomicBool>) {
        *self.0.drop_flag.lock().unwrap() = Some(flag);
    }
    fn gate(&self, gate: Arc<tokio::sync::Notify>) {
        *self.0.gate.lock().unwrap() = Some(gate);
    }
    fn calls(&self) -> Vec<Uuid> {
        self.0.calls.lock().unwrap().clone()
    }
    fn len(&self) -> usize {
        self.0.calls.lock().unwrap().len()
    }
    fn ended(&self) -> Vec<Uuid> {
        self.0.ended.lock().unwrap().clone()
    }
    fn details(&self) -> Vec<(Uuid, chrono::DateTime<chrono::Utc>, u8)> {
        self.0.details.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl SheetRefreshPort for FakePort {
    async fn run_scheduled(
        &self,
        _workspace: Uuid,
        workbook: Uuid,
        run: ScheduledRun,
    ) -> Result<RefreshOutcome, String> {
        self.0.calls.lock().unwrap().push(workbook);
        self.0
            .details
            .lock()
            .unwrap()
            .push((workbook, run.fired_at, run.attempt));
        let _guard = self.0.drop_flag.lock().unwrap().clone().map(DropGuard);
        let d = (self.0.delay_of.lock().unwrap())(workbook);
        if d > Duration::ZERO {
            tokio::time::sleep(d).await;
        }
        let gate = self.0.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        if *self.0.panic_on.lock().unwrap() == Some(workbook) {
            panic!("fake port panic");
        }
        if *self.0.fail_on.lock().unwrap() == Some(workbook) {
            return Err("fake port error".into());
        }
        self.0.ended.lock().unwrap().push(workbook);
        Ok(RefreshOutcome {
            state: "ok".into(),
            failed_tabs: Vec::new(),
            after: AfterRun::Next,
        })
    }
}

fn opts() -> RunnerOptions {
    RunnerOptions {
        tick: Duration::from_millis(20),
        concurrency: 4,
        lease: Duration::from_secs(5),
        renew_every: Duration::from_secs(1),
        max_late: Duration::from_secs(30 * 60),
    }
}

async fn eventually<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if f().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

fn start(
    db: &Db,
    port: &FakePort,
    o: RunnerOptions,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let cancel = CancellationToken::new();
    let h = spawn(db.clone(), Arc::new(port.clone()), o, cancel.clone());
    (cancel, h)
}

#[tokio::test]
async fn runs_a_due_row_once_and_moves_on() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let due = fx.row(wb).await.next_run_at.unwrap();
    let port = fake();
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("row moved on", || async {
        let r = fx.row(wb).await;
        r.next_run_at
            .map(|t| t > chrono::Utc::now())
            .unwrap_or(false)
            && r.claim_token.is_none()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    assert_eq!(port.calls(), vec![wb]);
    let d = port.details();
    assert_eq!(d[0].1, due, "fired_at is the due time");
    assert_eq!(d[0].2, 1);
    assert!(fx.row(wb).await.next_run_at.unwrap() > chrono::Utc::now());
}

#[tokio::test]
async fn two_runners_one_call_each() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let mut rows = Vec::new();
    for _ in 0..30 {
        let wb = fx.scheduled("0 8 * * *", "UTC").await;
        fx.due_ago(wb, 60).await;
        rows.push(wb);
    }
    let port = fake();
    let (c1, h1) = start(&fx.db, &port, opts());
    let (c2, h2) = start(&fx.db, &port, opts());
    eventually("30 calls", || async { port.len() == 30 }).await;
    eventually("all rows clean", || async {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM automation.sheet_refreshes \
              WHERE claim_token IS NULL AND next_run_at > now()",
        )
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
        n == 30
    })
    .await;
    c1.cancel();
    c2.cancel();
    h1.await.unwrap();
    h2.await.unwrap();
    let calls = port.calls();
    assert_eq!(calls.len(), 30);
    let mut uniq = calls.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), 30, "no workbook twice");
    for wb in rows {
        assert!(uniq.contains(&wb));
    }
}

#[tokio::test]
async fn a_slow_run_is_never_doubled() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let port = fake();
    port.delay(Duration::from_secs(9));
    // The lease is also how long this test's one thread or the database may stall before a
    // second run is correct behaviour, so it is kept well above what a busy CI machine does.
    let o = RunnerOptions {
        tick: Duration::from_millis(20),
        concurrency: 1,
        lease: Duration::from_secs(5),
        renew_every: Duration::from_millis(200),
        max_late: Duration::from_secs(30 * 60),
    };
    let (c1, h1) = start(&fx.db, &port, o);
    let (c2, h2) = start(&fx.db, &port, o);
    eventually("slow run started", || async { port.len() == 1 }).await;
    tokio::time::sleep(Duration::from_millis(5500)).await;
    assert_eq!(
        port.len(),
        1,
        "the second runner must not double a live lease"
    );
    eventually("slow run finished", || async {
        fx.row(wb).await.next_run_at.unwrap() > chrono::Utc::now()
    })
    .await;
    assert_eq!(port.len(), 1);
    c1.cancel();
    c2.cancel();
    h1.await.unwrap();
    h2.await.unwrap();
}

#[tokio::test]
async fn a_hanging_renewal_drops_the_run() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let port = fake();
    port.delay(Duration::from_secs(60));
    let dropped = Arc::new(AtomicBool::new(false));
    port.drop_flag(dropped.clone());
    let o = RunnerOptions {
        tick: Duration::from_millis(20),
        concurrency: 1,
        lease: Duration::from_secs(3),
        renew_every: Duration::from_millis(100),
        max_late: Duration::from_secs(30 * 60),
    };
    let (cancel, h) = start(&fx.db, &port, o);
    eventually("run started", || async { port.len() == 1 }).await;
    // A row lock makes every renewal wait without ever failing.
    let mut tx = fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM automation.sheet_refreshes WHERE workbook_id = $1 FOR UPDATE")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    eventually("run dropped while the renewal still waits", || async {
        dropped.load(Ordering::SeqCst)
    })
    .await;
    cancel.cancel();
    tx.rollback().await.unwrap();
    h.await.unwrap();
    assert!(port.ended().is_empty(), "the dropped run never ended");
}

#[tokio::test]
async fn a_run_that_ends_while_a_renewal_waits_is_kept() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let port = fake();
    let gate = Arc::new(tokio::sync::Notify::new());
    port.gate(gate.clone());
    let o = RunnerOptions {
        tick: Duration::from_millis(20),
        concurrency: 1,
        lease: Duration::from_secs(30),
        renew_every: Duration::from_millis(100),
        max_late: Duration::from_secs(30 * 60),
    };
    let (cancel, h) = start(&fx.db, &port, o);
    eventually("run started", || async { port.len() == 1 }).await;
    let mut tx = fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM automation.sheet_refreshes WHERE workbook_id = $1 FOR UPDATE")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    eventually("a renewal waits for the row", || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND query LIKE 'UPDATE automation.sheet_refreshes%')",
        )
        .fetch_one(&fx.db.pool)
        .await
        .unwrap()
    })
    .await;
    gate.notify_one();
    eventually("the run ends while the renewal still waits", || async {
        port.ended() == vec![wb]
    })
    .await;
    tx.rollback().await.unwrap();
    eventually("its result is written", || async {
        let r = fx.row(wb).await;
        r.claim_token.is_none() && r.next_run_at.unwrap() > chrono::Utc::now()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    assert_eq!(port.calls(), vec![wb], "not repeated");
}

#[tokio::test]
async fn a_lost_lease_cancels_the_run_and_writes_nothing() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let due = fx.row(wb).await.next_run_at.unwrap();
    let port = fake();
    port.delay(Duration::from_secs(60));
    let dropped = Arc::new(AtomicBool::new(false));
    port.drop_flag(dropped.clone());
    let o = RunnerOptions {
        tick: Duration::from_millis(20),
        concurrency: 4,
        lease: Duration::from_secs(2),
        renew_every: Duration::from_millis(100),
        max_late: Duration::from_secs(30 * 60),
    };
    let (cancel, h) = start(&fx.db, &port, o);
    eventually("run started", || async { port.len() == 1 }).await;
    let new_token = Uuid::new_v4();
    sqlx::query(
        "UPDATE automation.sheet_refreshes \
            SET claim_token = $2, lease_until = now() + interval '120 seconds' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(new_token)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a lost lease must drop the run within one renewal");
    let r = fx.row(wb).await;
    assert_eq!(r.claim_token, Some(new_token), "the new token stays");
    assert_eq!(r.next_run_at, Some(due), "nothing was written");
    cancel.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn a_dead_replica_is_replaced_once() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    // wb1: one abandoned claim whose lease expired -> replaced once, same fired_at.
    let wb1 = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb1, 60).await;
    let due1 = fx.row(wb1).await.next_run_at.unwrap();
    let _old = claim_due(&fx.db, 1, Duration::from_secs(60))
        .await
        .unwrap()
        .remove(0);
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET lease_until = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb1)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    // wb2: already reclaimed twice -> skipped, next time set, no port call.
    let wb2 = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb2, 60).await;
    sqlx::query(
        "UPDATE automation.sheet_refreshes \
            SET reclaims = 1, claim_token = $2, lease_until = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb2)
    .bind(Uuid::new_v4())
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let port = fake();
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("both rows done", || async {
        let r1 = fx.row(wb1).await;
        let r2 = fx.row(wb2).await;
        r1.next_run_at.unwrap() > chrono::Utc::now()
            && r1.claim_token.is_none()
            && r2.next_run_at.unwrap() > chrono::Utc::now()
            && r2.claim_token.is_none()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    assert_eq!(port.calls(), vec![wb1], "only the once-dead row runs");
    assert_eq!(port.details()[0].1, due1, "the same fired_at");
    assert_eq!(fx.row(wb1).await.attempt, 1);
    assert_eq!(fx.row(wb2).await.attempt, 1);
}

#[tokio::test]
async fn late_29_minutes_runs_and_31_does_not() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb_run = fx.scheduled("0 8 * * *", "UTC").await;
    let wb_skip = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb_run, 29 * 60).await;
    fx.due_ago(wb_skip, 31 * 60).await;
    let port = fake();
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("both rows finished", || async {
        let a = fx.row(wb_run).await;
        let b = fx.row(wb_skip).await;
        a.next_run_at.unwrap() > chrono::Utc::now()
            && a.claim_token.is_none()
            && b.next_run_at.unwrap() > chrono::Utc::now()
            && b.claim_token.is_none()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    assert_eq!(port.calls(), vec![wb_run]);
    assert!(fx.row(wb_skip).await.enabled);
}

#[tokio::test]
async fn one_late_run_not_many() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 * * * *", "UTC").await;
    fx.due_ago(wb, 20 * 60).await;
    let port = fake();
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("row moved on", || async {
        fx.row(wb).await.next_run_at.unwrap() > chrono::Utc::now()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    cancel.cancel();
    h.await.unwrap();
    assert_eq!(port.len(), 1, "one catch-up run, not one per missed hour");
}

#[tokio::test]
async fn a_slow_workbook_does_not_block_others() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let slow = fx.scheduled("0 8 * * *", "UTC").await;
    let mut fast = Vec::new();
    for _ in 0..10 {
        fast.push(fx.scheduled("0 8 * * *", "UTC").await);
    }
    for wb in std::iter::once(slow).chain(fast.iter().copied()) {
        fx.due_ago(wb, 60).await;
    }
    let port = fake();
    let slow_copy = slow;
    port.delay_of(move |wb| {
        if wb == slow_copy {
            Duration::from_millis(1500)
        } else {
            Duration::from_millis(5)
        }
    });
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("all 11 finished", || async { port.ended().len() == 11 }).await;
    let ended = port.ended();
    assert_eq!(ended.len(), 11);
    assert_eq!(
        ended.last(),
        Some(&slow),
        "the slow one finishes last: {ended:?}"
    );
    for wb in &fast {
        assert!(ended.contains(wb));
    }
    cancel.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn shutdown_releases_claims() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let due = fx.row(wb).await.next_run_at.unwrap();
    let port = fake();
    port.delay(Duration::from_secs(60));
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("run started", || async { port.len() == 1 }).await;
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), h)
        .await
        .expect("shutdown must finish")
        .unwrap();
    let r = fx.row(wb).await;
    assert_eq!(r.claim_token, None, "claim cleared");
    assert_eq!(r.reclaims, 0);
    assert!(r.enabled);
    assert_eq!(r.next_run_at, Some(due), "still due");
}

#[tokio::test]
async fn a_panic_does_not_stop_the_loop() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb_panic = fx.scheduled("0 8 * * *", "UTC").await;
    let wb_ok = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb_panic, 60).await;
    fx.due_ago(wb_ok, 60).await;
    let due_panic = fx.row(wb_panic).await.next_run_at.unwrap();
    let port = fake();
    port.panic_on(wb_panic);
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("both handled", || async {
        let p = fx.row(wb_panic).await;
        let o = fx.row(wb_ok).await;
        p.attempt == 2
            && p.retry_at.is_some()
            && p.claim_token.is_none()
            && o.next_run_at.unwrap() > chrono::Utc::now()
            && o.claim_token.is_none()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    let p = fx.row(wb_panic).await;
    assert!(p.enabled);
    assert_eq!(p.attempt, 2);
    assert_eq!(p.next_run_at, Some(due_panic), "retry keeps fired_at");
    assert!(p.retry_at.unwrap() > chrono::Utc::now() + chrono::Duration::seconds(250));
    assert_eq!(fx.row(wb_ok).await.attempt, 1);
    assert!(port.calls().contains(&wb_ok));
}

#[tokio::test]
async fn a_port_error_retries_once_then_gives_up() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let due = fx.row(wb).await.next_run_at.unwrap();
    let port = fake();
    port.fail_on(wb);
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("attempt 2 scheduled", || async {
        let r = fx.row(wb).await;
        r.attempt == 2 && r.retry_at.is_some() && r.claim_token.is_none()
    })
    .await;
    let r = fx.row(wb).await;
    assert!(r.enabled);
    assert_eq!(r.next_run_at, Some(due), "retry keeps fired_at");
    assert!(r.retry_at.unwrap() > chrono::Utc::now() + chrono::Duration::seconds(250));
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET retry_at = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    eventually("gave up and moved on", || async {
        let r = fx.row(wb).await;
        r.attempt == 1
            && r.retry_at.is_none()
            && r.claim_token.is_none()
            && r.next_run_at.unwrap() > chrono::Utc::now()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    assert_eq!(port.len(), 2, "one attempt plus one retry");
    assert!(port.details().iter().all(|d| d.2 == 1 || d.2 == 2));
    assert_eq!(port.details()[1].2, 2);
}

#[tokio::test]
async fn alerts_are_not_delayed() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    for _ in 0..4 {
        let wb = fx.scheduled("0 8 * * *", "UTC").await;
        fx.due_ago(wb, 60).await;
    }
    let port = fake();
    port.delay(Duration::from_secs(60));
    let (cancel, h) = start(&fx.db, &port, opts());
    eventually("4 refreshes waiting", || async { port.len() == 4 }).await;
    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', 'localhost', 8080, $2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(fx.ws)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let sched_id: Uuid = sqlx::query_scalar(
        "INSERT INTO automation.schedules \
            (workspace_id, type, name, crontab, timezone, next_run_at, database_id, sql, \
             validator_type, created_by) \
         VALUES ($1, 'alert', $2, '0 * * * *', 'UTC', now() - interval '1 minute', $3, \
                 'SELECT 1', 'not_null', $4) RETURNING id",
    )
    .bind(fx.ws)
    .bind(format!("alert-{}", Uuid::new_v4().simple()))
    .bind(db_id)
    .bind(fx.user)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let claimed = tokio::time::timeout(
        Duration::from_secs(1),
        egret_automation::scheduler::claim_due(&fx.db.pool, 20),
    )
    .await
    .expect("alerts must still be claimable while 4 refreshes wait")
    .unwrap();
    assert!(
        claimed.iter().any(|s| s.id == sched_id),
        "the due alert was claimed: {claimed:?}"
    );
    assert_eq!(port.len(), 4, "the refresh loop stayed at its 4 slots");
    cancel.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn archived_workspace_stays_due_until_unarchived() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 60).await;
    let due = fx.row(wb).await.next_run_at.unwrap();
    sqlx::query("UPDATE workspaces SET status = 'archived' WHERE id = $1")
        .bind(fx.ws)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let port = fake();
    let n = tick_once(&fx.db, Arc::new(port.clone()), opts()).await;
    assert_eq!(n, 0, "an archived workspace is not claimed");
    assert!(port.calls().is_empty());
    let r = fx.row(wb).await;
    assert!(r.enabled, "the row is left alone");
    assert_eq!(r.next_run_at, Some(due), "still due");
    assert_eq!(r.claim_token, None);
    assert_eq!(r.reclaims, 0);
    sqlx::query("UPDATE workspaces SET status = 'active' WHERE id = $1")
        .bind(fx.ws)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let n = tick_once(&fx.db, Arc::new(port.clone()), opts()).await;
    assert_eq!(n, 1, "unarchived: the normal run happens");
    assert_eq!(port.calls(), vec![wb]);
    let r = fx.row(wb).await;
    assert!(r.next_run_at.unwrap() > chrono::Utc::now());
    assert!(r.claim_token.is_none());
}

#[tokio::test]
async fn a_dead_replicas_run_is_retried_even_when_late() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 2 * 60 * 60).await;
    let _old = claim_due(&fx.db, 1, Duration::from_secs(60))
        .await
        .unwrap()
        .remove(0);
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET lease_until = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let port = fake();
    let n = tick_once(&fx.db, Arc::new(port.clone()), opts()).await;
    assert_eq!(
        n, 1,
        "a lost replica's run is rerun (D7), not skipped as late"
    );
    assert_eq!(port.calls(), vec![wb]);
    let r = fx.row(wb).await;
    assert!(r.next_run_at.unwrap() > chrono::Utc::now());
    assert!(r.claim_token.is_none());
}

#[tokio::test]
async fn a_released_run_is_retried_even_when_late() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = setup().await else { return };
    let wb = fx.scheduled("0 8 * * *", "UTC").await;
    fx.due_ago(wb, 2 * 60 * 60).await;
    let c = claim_due(&fx.db, 1, Duration::from_secs(60))
        .await
        .unwrap()
        .remove(0);
    assert!(release(&fx.db, &c).await.unwrap());
    let port = fake();
    let n = tick_once(&fx.db, Arc::new(port.clone()), opts()).await;
    assert_eq!(
        n, 1,
        "a released claim is rerun at once, not skipped as late"
    );
    assert_eq!(port.calls(), vec![wb]);
    let r = fx.row(wb).await;
    assert!(r.next_run_at.unwrap() > chrono::Utc::now());
    assert!(r.claim_token.is_none());
}
