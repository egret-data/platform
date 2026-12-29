//! S4 B4 + Airflow A1: a workbook's schedule is a row of `automation.sheet_refreshes` that runs
//! as the owner (spec §4.2, §4.3, §4.5, §4.6, §10). DB-gated; uses the fixture of `common` and
//! no workflow type.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::{DateTime, Timelike, Utc};
use common::*;
use egret_analytics_api::{AfterRun, RefreshOutcome, ScheduledRun, SheetRefreshPort};
use egret_automation::sheet_refresh::next_fire::next_fire;
use egret_automation::sheet_refresh::runner::{tick_once, RunnerOptions};
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_sheets::dto::RefreshStatus;
use egret_sheets::refresh::schedule::{ScheduledRefresh, SheetNotifier};
use serde_json::{json, Value};
use uuid::Uuid;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Call = (Uuid, Uuid, Uuid, String, RefreshStatus);

const HANG: Duration = Duration::from_secs(60);

async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(HANG, f).await.unwrap_or_else(|_| {
        panic!("{what} did not finish within {HANG:?}: a schedule or retry loop hangs")
    })
}

struct FakeNotifier {
    calls: Mutex<Vec<Call>>,
    fail: bool,
}

#[async_trait]
impl SheetNotifier for FakeNotifier {
    async fn refresh_failed(
        &self,
        workspace: Uuid,
        owner: Uuid,
        workbook: Uuid,
        name: &str,
        status: &RefreshStatus,
    ) -> Result<(), String> {
        self.calls.lock().unwrap().push((
            workspace,
            owner,
            workbook,
            name.to_string(),
            status.clone(),
        ));
        if self.fail {
            Err("no_smtp".into())
        } else {
            Ok(())
        }
    }
}

struct Sx {
    f: Fixture,
    ws: Uuid,
    notifier: Arc<FakeNotifier>,
    port: Arc<ScheduledRefresh>,
}

async fn sx_with(fail_notify: bool) -> Sx {
    let notifier = Arc::new(FakeNotifier {
        calls: Mutex::new(Vec::new()),
        fail: fail_notify,
    });
    let nf = notifier.clone();
    let f = fixture_with(move |st| {
        let db = st.db.clone();
        st.sheets.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db)));
        st.sheets.notifier = Some(nf);
    })
    .await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let port = Arc::new(ScheduledRefresh::new(f.state.clone()));
    Sx {
        f,
        ws,
        notifier,
        port,
    }
}

async fn sx() -> Sx {
    sx_with(false).await
}

fn daily_hcm() -> Value {
    json!({ "mode": "scheduled", "enabled": true, "schedule": {
        "cadence": "daily", "minute": 0, "hour": 8, "weekday": null,
        "timezone": "Asia/Ho_Chi_Minh" } })
}

struct Row {
    cron: String,
    timezone: String,
    enabled: bool,
    next_run_at: Option<DateTime<Utc>>,
    generation: i64,
}

impl Sx {
    async fn row(&self, wb: Uuid) -> Option<Row> {
        type RowT = (String, String, bool, Option<DateTime<Utc>>, i64);
        let r: Option<RowT> = sqlx::query_as(
            "SELECT cron, timezone, enabled, next_run_at, generation \
               FROM automation.sheet_refreshes WHERE workbook_id = $1",
        )
        .bind(wb)
        .fetch_optional(&self.f.db.pool)
        .await
        .unwrap();
        r.map(|(cron, timezone, enabled, next_run_at, generation)| Row {
            cron,
            timezone,
            enabled,
            next_run_at,
            generation,
        })
    }

    /// What the scheduler does for a row now due: the run as the owner.
    async fn fire(&self, wb: Uuid) -> RefreshOutcome {
        bounded(
            "the scheduled run",
            self.port.run_scheduled(
                self.ws,
                wb,
                ScheduledRun {
                    fired_at: Utc::now(),
                    attempt: 1,
                },
            ),
        )
        .await
        .expect("the scheduled run returned")
    }

    /// Make the row due and run one real runner tick. Returns how many runs started.
    async fn fire_due(&self, wb: Uuid) -> usize {
        sqlx::query(
            "UPDATE automation.sheet_refreshes \
                SET next_run_at = now() - interval '1 minute' \
              WHERE workbook_id = $1 AND enabled",
        )
        .bind(wb)
        .execute(&self.f.db.pool)
        .await
        .unwrap();
        let port: Arc<dyn SheetRefreshPort> = self.port.clone();
        let opts = RunnerOptions {
            tick: Duration::from_millis(20),
            concurrency: 4,
            lease: Duration::from_secs(120),
            renew_every: Duration::from_secs(1),
            max_late: Duration::from_secs(30 * 60),
        };
        bounded("one runner tick", tick_once(&self.f.db, port, opts)).await
    }

    async fn scheduled_workbook(&self) -> Uuid {
        let wb = self.f.workbook(&[("t1", "orders")]).await;
        let (s, v) = bounded(
            "saving the schedule",
            self.f.put_refresh(wb, &self.f.owner_tok, daily_hcm()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        wb
    }

    fn notified(&self) -> usize {
        self.notifier.calls.lock().unwrap().len()
    }
}

#[tokio::test]
async fn a_daily_schedule_makes_one_row_with_its_cron_zone_and_next_run() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let r = x.row(wb).await.expect("the schedule row");
    assert_eq!(r.cron, "0 8 * * *");
    assert_eq!(r.timezone, "Asia/Ho_Chi_Minh");
    assert!(r.enabled);
    let next = r.next_run_at.expect("a next date");
    // 08:00 in Ho Chi Minh is 01:00 UTC.
    assert_eq!((next.hour(), next.minute()), (1, 0), "{next}");
    assert!(next > Utc::now() && next <= Utc::now() + chrono::Duration::hours(25));
    // The policy shows the same date.
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let shown: DateTime<Utc> = v["next_run_at"]
        .as_str()
        .expect("next_run_at")
        .parse()
        .unwrap();
    assert_eq!(shown, next);
    // Saving the same schedule again writes nothing.
    let (s, _) = x.f.put_refresh(wb, &x.f.owner_tok, daily_hcm()).await;
    assert_eq!(s, StatusCode::OK);
    let r2 = x.row(wb).await.unwrap();
    assert_eq!(r2.generation, 1);
    assert_eq!(r2.next_run_at, r.next_run_at);
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM automation.sheet_refreshes WHERE workspace_id = $1",
    )
    .bind(x.ws)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn the_scheduled_run_moves_the_point_as_the_owner_and_audits_via_schedule() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    x.f.engine.set_snapshot(Snap::Id(2));
    x.f.engine.clear();
    x.f.drain_audit().await;
    let n = x.fire_due(wb).await;
    assert_eq!(n, 1);
    let (s, after) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{after}");
    assert!(
        after["point_at"].as_str() > before["point_at"].as_str(),
        "{before} -> {after}"
    );
    assert_eq!(after["status"]["state"], json!("ok"));
    assert_eq!(after["status"]["via"], json!("schedule"));
    let d = sheet_mutation(&x.f.drain_audit().await, "sheet.refresh", wb).expect("audit");
    assert_eq!(
        (d["via"].clone(), d["status"].clone()),
        (json!("schedule"), json!("ok"))
    );
    // Every statement ran as the owner; the only other identity is the service's snapshot read.
    let log = x.f.engine.log();
    assert!(!log.is_empty());
    assert!(
        log.iter().all(|(p, _)| *p == x.f.owner || *p == SERVICE),
        "{log:?}"
    );
    assert_eq!(x.notified(), 0, "a good run sends nothing");
    assert!(x.row(wb).await.unwrap().next_run_at.unwrap() > Utc::now());
}

#[tokio::test]
async fn the_scheduled_run_fails_when_the_owner_lost_the_source_and_tells_once() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), egret_core::Error::Forbidden));
    let out = x.fire(wb).await;
    assert_eq!(out.state, "failed");
    assert_eq!(out.after, AfterRun::Next);
    let (s, after) = x.f.get_refresh(wb, &x.f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{after}");
    assert_eq!(after["status"]["state"], json!("failed"));
    assert_eq!(
        after["status"]["tabs"][0]["code"],
        json!("source_forbidden")
    );
    assert_eq!(after["point_at"], before["point_at"], "the old point stays");
    let calls = x.notifier.calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (ws, owner, workbook, _name, status) = &calls[0];
    assert_eq!((*ws, *owner, *workbook), (x.ws, x.f.owner, wb));
    assert_eq!(status.tabs[0].code, "source_forbidden");
}

#[tokio::test]
async fn a_failed_update_for_everyone_sends_no_email() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), egret_core::Error::Forbidden));
    let (s, v) = x.f.run(wb, &x.f.editor_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"], json!("failed"));
    assert_eq!(v["via"], json!("update"));
    assert_eq!(x.notified(), 0);
}

#[tokio::test]
async fn without_smtp_the_failure_is_audited_by_kind_only() {
    let _g = DB_LOCK.lock().await;
    let x = sx_with(true).await;
    let wb = x.scheduled_workbook().await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), egret_core::Error::Forbidden));
    x.f.drain_audit().await;
    let out = x.fire(wb).await;
    assert_eq!(out.state, "failed");
    assert_eq!(x.notified(), 1);
    let d = sheet_mutation(&x.f.drain_audit().await, "sheet.refresh_notify_failed", wb)
        .expect("sheet.refresh_notify_failed");
    assert_eq!(d["kind"], json!("no_smtp"));
    assert_eq!(
        d.as_object().unwrap().len(),
        2,
        "kind and version only, never an address: {d}"
    );
}

#[tokio::test]
async fn removed_owner_pauses_schedule_and_runs_nothing() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    sqlx::query(
        "DELETE FROM access_grants WHERE principal_type = 'user' AND principal_id = $1 \
            AND scope_type = 'workspace' AND scope_id = $2",
    )
    .bind(x.f.owner)
    .bind(x.ws)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    x.f.engine.clear();
    let out = x.fire(wb).await;
    assert_eq!(out.state, "failed", "{out:?}");
    assert_eq!(out.after, AfterRun::Stop);
    assert_eq!(out.failed_tabs, vec!["owner_inactive".to_string()]);
    assert!(
        x.f.engine.log().is_empty(),
        "not one query, not even the service identity's: {:?}",
        x.f.engine.log()
    );
    let (s, v) = x.f.get_refresh(wb, &x.f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(false), "the schedule is paused");
    assert_eq!(v["status"]["state"], json!("failed"));
    assert_eq!(v["status"]["tabs"][0]["code"], json!("owner_inactive"));
    assert_eq!(v["next_run_at"], Value::Null);
    let r = x.row(wb).await.expect("the row stays");
    assert!(!r.enabled, "the row is disabled");
    assert_eq!(r.next_run_at, None);
    assert_eq!(x.notified(), 0, "nobody to tell");
}

#[tokio::test]
async fn a_deactivated_owner_also_runs_nothing() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(x.f.owner)
        .execute(&x.f.db.pool)
        .await
        .unwrap();
    x.f.engine.clear();
    let out = x.fire(wb).await;
    assert_eq!(out.state, "failed");
    assert!(x.f.engine.log().is_empty(), "{:?}", x.f.engine.log());
    let r = x.row(wb).await.unwrap();
    assert!(!r.enabled);
    assert_eq!(r.next_run_at, None);
}

#[tokio::test]
async fn trash_restore_and_delete_follow_the_row() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let call = |m: &'static str, p: String| {
        let f = &x.f;
        async move { f.call(m, &p, &f.owner_tok, None).await }
    };
    let (s, _) = call("POST", format!("/{wb}/trash")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let r = x.row(wb).await.expect("row kept");
    assert!(!r.enabled, "trashed: row disabled");
    assert_eq!(r.next_run_at, None);
    // A run that fires anyway does nothing and says nothing.
    x.f.engine.clear();
    let out = x.fire(wb).await;
    assert_eq!(out.state, "skipped", "{out:?}");
    assert!(x.f.engine.log().is_empty());
    assert_eq!(x.notified(), 0);
    let (s, _) = call("POST", format!("/{wb}/restore")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let r = x.row(wb).await.expect("row kept");
    assert!(
        r.enabled && r.next_run_at.is_some(),
        "restored: same schedule, on again"
    );
    // Permanent delete removes the row.
    call("POST", format!("/{wb}/trash")).await;
    let (s, _) = call("DELETE", format!("/{wb}")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(x.row(wb).await.is_none());
    // A run fired after the delete is skipped, with no email.
    let out = x.fire(wb).await;
    assert_eq!(out.state, "skipped", "{out:?}");
    assert_eq!(x.notified(), 0);
}

#[tokio::test]
async fn a_paused_schedule_stays_paused_through_trash_and_restore() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let mut paused = daily_hcm();
    paused["enabled"] = json!(false);
    let (s, v) = x.f.put_refresh(wb, &x.f.owner_tok, paused).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    x.f.call("POST", &format!("/{wb}/trash"), &x.f.owner_tok, None)
        .await;
    x.f.call("POST", &format!("/{wb}/restore"), &x.f.owner_tok, None)
        .await;
    let r = x.row(wb).await.unwrap();
    assert!(!r.enabled, "restore must not resume what an admin paused");
    assert_eq!(r.next_run_at, None);
}

#[tokio::test]
async fn switching_to_on_open_removes_the_row() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    assert!(x.row(wb).await.is_some());
    let (s, v) =
        x.f.put_refresh(
            wb,
            &x.f.owner_tok,
            json!({ "mode": "on_open", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(x.row(wb).await.is_none());
}

#[tokio::test]
async fn a_blocked_workspace_refuses_a_new_schedule_and_leaves_an_existing_row_alone() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let existing = x.scheduled_workbook().await;
    sqlx::query(
        "UPDATE workspaces SET settings = jsonb_set(settings, '{sheets}', \
           COALESCE(settings -> 'sheets', '{}'::jsonb) || '{\"refresh_schedules\":\"block\"}') \
          WHERE id = $1",
    )
    .bind(x.ws)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let fresh = x.f.workbook(&[("t1", "orders")]).await;
    let (s, v) = x.f.put_refresh(fresh, &x.f.owner_tok, daily_hcm()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("schedules_blocked"));
    assert!(x.row(fresh).await.is_none());
    // The existing one keeps its row, and can still be paused.
    let r = x.row(existing).await.unwrap();
    assert!(r.enabled && r.next_run_at.is_some());
    let mut paused = daily_hcm();
    paused["enabled"] = json!(false);
    let (s, v) = x.f.put_refresh(existing, &x.f.owner_tok, paused).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(!x.row(existing).await.unwrap().enabled);
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn runs_between(cron: &str, zone: &str, from: &str, to: &str) -> Vec<DateTime<Utc>> {
    let mut out = Vec::new();
    let end = utc(to);
    let mut t = utc(from);
    while let Ok(next) = next_fire(cron, zone, t) {
        if next >= end {
            break;
        }
        out.push(next);
        t = next;
    }
    out
}

/// D8: Amsterdam/Berlin 02:30 fires once on each change day — the spring gap day runs once,
/// and the repeated hour does not fire a second time the same day.
#[tokio::test]
async fn europe_berlin_0230_runs_once_on_each_change_day() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let wb = x.f.workbook(&[("t1", "orders")]).await;
    let (s, v) =
        x.f.put_refresh(
            wb,
            &x.f.owner_tok,
            json!({ "mode": "scheduled", "enabled": true, "schedule": {
                "cadence": "daily", "minute": 30, "hour": 2, "weekday": null,
                "timezone": "Europe/Berlin" } }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let r = x.row(wb).await.unwrap();
    assert_eq!(r.cron, "30 2 * * *");
    assert_eq!(r.timezone, "Europe/Berlin");
    let spring = runs_between(
        "30 2 * * *",
        "Europe/Berlin",
        "2027-03-27T23:00:00Z",
        "2027-03-28T22:00:00Z",
    );
    assert_eq!(spring, vec![utc("2027-03-28T01:00:00Z")]);
    let fall = runs_between(
        "30 2 * * *",
        "Europe/Berlin",
        "2027-10-30T22:00:00Z",
        "2027-10-31T23:00:00Z",
    );
    assert_eq!(fall, vec![utc("2027-10-31T00:30:00Z")]);
}

/// The row is keyed by the workbook's id, so a rename (or a same-named workbook elsewhere) can
/// never reach another workbook's row.
#[tokio::test]
async fn each_workbook_has_its_own_row_named_by_its_id() {
    let _g = DB_LOCK.lock().await;
    let x = sx().await;
    let a = x.scheduled_workbook().await;
    let b = x.scheduled_workbook().await;
    assert_ne!(a, b);
    assert!(x.row(a).await.is_some());
    assert!(x.row(b).await.is_some());
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM automation.sheet_refreshes WHERE workspace_id = $1",
    )
    .bind(x.ws)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 2);
}
