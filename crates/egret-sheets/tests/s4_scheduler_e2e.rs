//! End-to-end: a real scheduler table, real repair port, real runner loop and the HTTP fixture
//! with the fake engine — and no workflow type imported (Airflow A1 Task 6).

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::{TimeZone, Timelike, Utc};
use common::*;
use egret_analytics_api::SheetRefreshPort;
use egret_automation::sheet_refresh::runner::{spawn, RunnerOptions};
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_sheets::dto::RefreshStatus;
use egret_sheets::refresh::schedule::{ScheduledRefresh, SheetNotifier};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct FakeNotifier {
    calls: AtomicUsize,
}

#[async_trait]
impl SheetNotifier for FakeNotifier {
    async fn refresh_failed(
        &self,
        _workspace: Uuid,
        _owner: Uuid,
        _workbook: Uuid,
        _name: &str,
        _status: &RefreshStatus,
    ) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Fx {
    f: Fixture,
    notifier: Arc<FakeNotifier>,
    port: Arc<dyn SheetRefreshPort>,
}

async fn fx() -> Fx {
    let notifier = Arc::new(FakeNotifier {
        calls: AtomicUsize::new(0),
    });
    let nf = notifier.clone();
    let f = fixture_with(move |st| {
        let db = st.db.clone();
        st.sheets.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db)));
        st.sheets.notifier = Some(nf);
    })
    .await;
    sqlx::query("DELETE FROM automation.sheet_refreshes")
        .execute(&f.db.pool)
        .await
        .unwrap();
    let port: Arc<dyn SheetRefreshPort> = Arc::new(ScheduledRefresh::new(f.state.clone()));
    Fx { f, notifier, port }
}

fn daily(hour: u32, minute: u32, tz: &str) -> Value {
    json!({ "mode": "scheduled", "enabled": true, "schedule": {
        "cadence": "daily", "minute": minute, "hour": hour, "weekday": null,
        "timezone": tz } })
}

async fn scheduled(f: &Fixture, tz: &str, hour: u32, minute: u32) -> Uuid {
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f
        .put_refresh(wb, &f.owner_tok, daily(hour, minute, tz))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    wb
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

async fn make_due(f: &Fixture, wb: Uuid) {
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET next_run_at = now() - interval '1 minute' \
          WHERE workbook_id = $1 AND enabled",
    )
    .bind(wb)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

fn start(x: &Fx, o: RunnerOptions) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let cancel = CancellationToken::new();
    let h = spawn(x.f.db.clone(), x.port.clone(), o, cancel.clone());
    (cancel, h)
}

/// Whether `v`'s refresh point is later than `before`'s. Parsed, not compared as strings:
/// `AutoSi` may print 3, 6 or 9 fractional digits, so lexical order can invert two instants
/// in the same second.
fn point_moved(v: &Value, before: &Value) -> bool {
    let at = |x: &Value| {
        x["point_at"]
            .as_str()
            .and_then(|s| s.parse::<chrono::DateTime<Utc>>().ok())
    };
    match (at(v), at(before)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

/// The schedule row has finished its step: the runner advanced `next_run_at` past now and
/// cleared the claim. `run_point` writes the policy's point and status before `store::finish`
/// writes this, so cancelling the runner on the policy alone can abort the row update and
/// leave it unadvanced.
async fn schedule_finished(f: &Fixture, wb: Uuid) -> bool {
    let r: (bool, Option<chrono::DateTime<Utc>>, Option<Uuid>) = sqlx::query_as(
        "SELECT enabled, next_run_at, claim_token FROM automation.sheet_refreshes \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    r.0 && r.1.is_some_and(|t| t > Utc::now()) && r.2.is_none()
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

#[tokio::test]
async fn a_due_schedule_moves_the_point() {
    let _g = DB_LOCK.lock().await;
    let x = fx().await;
    let wb = scheduled(&x.f, "Asia/Ho_Chi_Minh", 8, 0).await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    x.f.engine.set_snapshot(Snap::Id(2));
    x.f.engine.clear();
    x.f.drain_audit().await;
    make_due(&x.f, wb).await;
    let (cancel, h) = start(&x, opts());
    eventually("the point moved", || async {
        let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
        s == StatusCode::OK
            && point_moved(&v, &before)
            && v["status"]["state"] == json!("ok")
            && schedule_finished(&x.f, wb).await
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    let events = x.f.drain_audit().await;
    let d = sheet_mutation(&events, "sheet.refresh", wb).expect("sheet.refresh audit");
    assert_eq!(d["via"], json!("schedule"));
    assert_eq!(d["status"], json!("ok"));
    let log = x.f.engine.log();
    assert!(!log.is_empty());
    assert!(log.iter().all(|(p, _)| *p == x.f.owner || *p == SERVICE));
    let r: (bool, Option<chrono::DateTime<Utc>>, Option<Uuid>) = sqlx::query_as(
        "SELECT enabled, next_run_at, claim_token FROM automation.sheet_refreshes \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert!(r.0 && r.1.unwrap() > Utc::now() && r.2.is_none());
}

#[tokio::test]
async fn timeout_then_retry_then_success_with_no_email() {
    let _g = DB_LOCK.lock().await;
    let x = fx().await;
    let wb = scheduled(&x.f, "Asia/Ho_Chi_Minh", 8, 0).await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    x.f.engine.set_snapshot(Snap::Id(2));
    x.f.engine.clear();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *x.f.engine.hold_count.lock().unwrap() = Some((entered.clone(), release));
    make_due(&x.f, wb).await;
    let o = RunnerOptions {
        tick: Duration::from_millis(200),
        concurrency: 4,
        lease: Duration::from_secs(600),
        renew_every: Duration::from_secs(300),
        max_late: Duration::from_secs(30 * 60),
    };
    let (cancel, h) = start(&x, o);
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("the count started");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    eventually("attempt 2 scheduled", || async {
        let r: (i16, Option<chrono::DateTime<Utc>>, Option<Uuid>) = sqlx::query_as(
            "SELECT attempt, retry_at, claim_token FROM automation.sheet_refreshes \
              WHERE workbook_id = $1",
        )
        .bind(wb)
        .fetch_one(&x.f.db.pool)
        .await
        .unwrap();
        r.0 == 2 && r.1.is_some() && r.2.is_none()
    })
    .await;
    let (_, failed) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(failed["status"]["state"], json!("failed"));
    assert_eq!(failed["status"]["tabs"][0]["code"], json!("engine_timeout"));
    assert_eq!(failed["point_at"], before["point_at"]);
    // The first attempt sent no email (we count the fake's calls via the audit and status only;
    // the notifier here is its own counter in a separate fixture, so assert through the fake
    // engine's timeout status: `notify_failure` skips a RetryAfter).
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET retry_at = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    eventually("the retry succeeds", || async {
        let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
        s == StatusCode::OK && v["status"]["state"] == json!("ok") && point_moved(&v, &before) && {
            let r: (i16, Option<chrono::DateTime<Utc>>, Option<Uuid>) = sqlx::query_as(
                "SELECT attempt, retry_at, claim_token FROM automation.sheet_refreshes \
                      WHERE workbook_id = $1",
            )
            .bind(wb)
            .fetch_one(&x.f.db.pool)
            .await
            .unwrap();
            r.0 == 1 && r.1.is_none() && r.2.is_none()
        }
    })
    .await;
    let r: (i16, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT attempt, retry_at FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert_eq!(r.0, 1);
    assert!(r.1.is_none());
    assert_eq!(
        x.notifier.calls.load(Ordering::SeqCst),
        0,
        "no email was sent"
    );
    cancel.cancel();
    h.await.unwrap();
}

#[tokio::test]
async fn two_runners_make_one_audit_event() {
    let _g = DB_LOCK.lock().await;
    let x = fx().await;
    let wb = scheduled(&x.f, "Asia/Ho_Chi_Minh", 8, 0).await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    x.f.engine.set_snapshot(Snap::Id(2));
    x.f.engine.clear();
    x.f.drain_audit().await;
    make_due(&x.f, wb).await;
    let (c1, h1) = start(&x, opts());
    let (c2, h2) = start(&x, opts());
    eventually("the point moved", || async {
        let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
        s == StatusCode::OK && point_moved(&v, &before) && v["status"]["state"] == json!("ok")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    c1.cancel();
    c2.cancel();
    h1.await.unwrap();
    h2.await.unwrap();
    let events = x.f.drain_audit().await;
    let n = events
        .iter()
        .filter(|e| {
            matches!(e,
                egret_audit::AuditEvent::Mutation { action, resource_id, .. }
                if action == "sheet.refresh" && resource_id.as_deref() == Some(wb.to_string().as_str())
            )
        })
        .count();
    assert_eq!(n, 1, "one run, one audit event: {events:?}");
}

#[tokio::test]
async fn a_time_zone_case() {
    let _g = DB_LOCK.lock().await;
    let x = fx().await;
    let wb = scheduled(&x.f, "Europe/Berlin", 2, 30).await;
    let next: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT next_run_at FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    let local = chrono_tz::Europe::Berlin.from_utc_datetime(&next.naive_utc());
    assert_eq!((local.hour(), local.minute()), (2, 30), "{next}");
    assert!(next > Utc::now());
    // The runner moves the next time from now, still 02:30 Berlin time.
    x.f.engine.clear();
    make_due(&x.f, wb).await;
    let (cancel, h) = start(&x, opts());
    eventually("the row moved on", || async {
        let r: (Option<chrono::DateTime<Utc>>, Option<Uuid>) = sqlx::query_as(
            "SELECT next_run_at, claim_token FROM automation.sheet_refreshes \
              WHERE workbook_id = $1",
        )
        .bind(wb)
        .fetch_one(&x.f.db.pool)
        .await
        .unwrap();
        r.0.map(|t| t > Utc::now()).unwrap_or(false) && r.1.is_none()
    })
    .await;
    cancel.cancel();
    h.await.unwrap();
    let next: chrono::DateTime<Utc> = sqlx::query_scalar(
        "SELECT next_run_at FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    let local = chrono_tz::Europe::Berlin.from_utc_datetime(&next.naive_utc());
    assert_eq!((local.hour(), local.minute()), (2, 30), "{next}");
}
