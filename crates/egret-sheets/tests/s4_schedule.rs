//! S4 B4: a workbook's schedule is a hidden workflow flow that runs as the owner (spec §4.2,
//! §4.3, §4.5, §4.6, §10). DB-gated. The flow, its trigger and its task are the real ones
//! (`egret-workflow`); the engine is the fake of `common`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::{DateTime, Timelike, Utc};
use common::*;
use egret_analytics_api::SheetRefreshPort;
use egret_core::Error;
use egret_sheets::dto::RefreshStatus;
use egret_sheets::refresh::schedule::{ScheduledRefresh, SheetNotifier};
use egret_workflow::executor::RunState;
use egret_workflow::managed::SheetFlows;
use egret_workflow::worker::handlers::sheets_refresh::RefreshWorkbook;
use egret_workflow::worker::{TaskHandler, TaskInput};
use serde_json::{json, Value};
use uuid::Uuid;

type Call = (Uuid, Uuid, Uuid, String, RefreshStatus);

/// No wait in this file should take more than a few seconds. A broken schedule or retry loop
/// (QA S3 on B4) must fail the test inside a minute rather than hang the suite.
const HANG: Duration = Duration::from_secs(60);

async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(HANG, f).await.unwrap_or_else(|_| {
        panic!("{what} did not finish within {HANG:?}: a schedule or retry loop hangs")
    })
}

#[derive(Default)]
struct FakeNotifier {
    calls: Mutex<Vec<Call>>,
    /// Answer `Err` (no SMTP configured).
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
        fail: fail_notify,
        ..Default::default()
    });
    let n = notifier.clone();
    let f = fixture_with(move |st| {
        st.sheets.refresh_flow = Some(Arc::new(SheetFlows::new(st.db.clone())));
        st.sheets.notifier = Some(n);
    })
    .await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let port = Arc::new(ScheduledRefresh::new(f.state.clone()).with_retry_after(Duration::ZERO));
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

fn task(ws: Uuid, wb: Uuid) -> TaskInput {
    TaskInput {
        workspace_id: ws,
        execution_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        task_id: "refresh".into(),
        type_id: "io.egret.sheets.RefreshWorkbook".into(),
        value: None,
        attempt: 1,
        spec: json!({ "workbook": wb.to_string() }),
        render: egret_workflow::runners::RenderContext::new(),
        timeout: None,
        working_dir: None,
        principal: None,
        claimed_at: Utc::now(),
        log: egret_workflow::logs::RunLog::discard(),
    }
}

impl Sx {
    /// What the scheduler does at the trigger's date: the flow's task runs.
    async fn fire(&self, wb: Uuid) -> egret_workflow::worker::Outcome {
        bounded(
            "the scheduled run",
            RefreshWorkbook::with_port(self.port.clone() as Arc<dyn SheetRefreshPort>)
                .run(&task(self.ws, wb)),
        )
        .await
        .unwrap()
    }

    async fn flow(&self, wb: Uuid) -> Option<(Uuid, String, Option<String>)> {
        sqlx::query_as(
            "SELECT id, source, managed_by FROM workflow.flows \
              WHERE workspace_id = $1 AND namespace = 'egret.sheets' AND flow_id = $2",
        )
        .bind(self.ws)
        .bind(format!("refresh-{wb}"))
        .fetch_optional(&self.f.db.pool)
        .await
        .unwrap()
    }

    /// `(disabled, next_evaluation_date)` of the flow's one trigger.
    async fn trigger(&self, wb: Uuid) -> Option<(bool, Option<DateTime<Utc>>)> {
        sqlx::query_as(
            "SELECT t.disabled, t.next_evaluation_date FROM workflow.triggers t \
               JOIN workflow.flows f ON f.id = t.flow_id \
              WHERE f.workspace_id = $1 AND f.flow_id = $2",
        )
        .bind(self.ws)
        .bind(format!("refresh-{wb}"))
        .fetch_optional(&self.f.db.pool)
        .await
        .unwrap()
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
async fn a_daily_schedule_makes_one_hidden_flow_with_its_cron_zone_and_next_run() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, source, managed) = x.flow(wb).await.expect("the hidden flow");
    assert_eq!(managed.as_deref(), Some("sheets"));
    assert!(source.contains("\"0 8 * * *\""), "{source}");
    assert!(source.contains("Asia/Ho_Chi_Minh"), "{source}");
    assert!(
        source.contains("io.egret.sheets.RefreshWorkbook"),
        "{source}"
    );
    let (disabled, next) = x.trigger(wb).await.expect("its trigger");
    assert!(!disabled);
    // 08:00 in Ho Chi Minh is 01:00 UTC.
    let next = next.expect("a next date");
    assert_eq!((next.hour(), next.minute()), (1, 0), "{next}");
    assert!(next > Utc::now() && next <= Utc::now() + chrono::Duration::hours(25));
    // The policy shows the same date.
    let (_, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    let shown: DateTime<Utc> = v["next_run_at"]
        .as_str()
        .expect("next_run_at")
        .parse()
        .unwrap();
    assert_eq!(shown, next);
    // Saving the same schedule again adds no flow.
    let (s, _) = x.f.put_refresh(wb, &x.f.owner_tok, daily_hcm()).await;
    assert_eq!(s, StatusCode::OK);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE workspace_id = $1")
        .bind(x.ws)
        .fetch_one(&x.f.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn the_scheduled_run_moves_the_point_as_the_owner_and_audits_via_schedule() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    x.f.engine.set_snapshot(Snap::Id(2));
    x.f.engine.clear();
    x.f.drain_audit().await;
    let out = x.fire(wb).await;
    assert_eq!(out.state, RunState::Success, "{out:?}");
    let (_, after) = x.f.get_refresh(wb, &x.f.owner_tok).await;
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
}

#[tokio::test]
async fn an_owner_who_lost_read_fails_the_run_and_is_told_exactly_once() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), Error::Forbidden));
    let out = x.fire(wb).await;
    assert_eq!(out.state, RunState::Failed, "{out:?}");
    let (_, after) = x.f.get_refresh(wb, &x.f.viewer_tok).await;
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

/// The email is for the schedule and the owner's own Run now; "Update for everyone" shows the
/// error to the caller instead (spec §4.3 step 3).
#[tokio::test]
async fn a_failed_update_for_everyone_sends_no_email() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), Error::Forbidden));
    let (s, v) = x.f.run(wb, &x.f.editor_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"], json!("failed"));
    assert_eq!(v["via"], json!("update"));
    assert_eq!(x.notified(), 0);
}

#[tokio::test]
async fn without_smtp_the_failure_is_audited_by_kind_only() {
    let x = sx_with(true).await;
    let wb = x.scheduled_workbook().await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), Error::Forbidden));
    x.f.drain_audit().await;
    let out = x.fire(wb).await;
    assert_eq!(out.state, RunState::Failed);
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
    assert_eq!(out.state, RunState::Failed, "{out:?}");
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
    let (disabled, _) = x.trigger(wb).await.expect("the flow stays");
    assert!(disabled, "the flow's trigger is off");
    assert_eq!(x.notified(), 0, "nobody to tell");
}

#[tokio::test]
async fn a_deactivated_owner_also_runs_nothing() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(x.f.owner)
        .execute(&x.f.db.pool)
        .await
        .unwrap();
    x.f.engine.clear();
    let out = x.fire(wb).await;
    assert_eq!(out.state, RunState::Failed);
    assert!(x.f.engine.log().is_empty(), "{:?}", x.f.engine.log());
}

#[tokio::test]
async fn trash_restore_and_delete_follow_the_flow() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let call = |m: &'static str, p: String| {
        let f = &x.f;
        async move { f.call(m, &p, &f.owner_tok, None).await }
    };
    let (s, _) = call("POST", format!("/{wb}/trash")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (disabled, _) = x.trigger(wb).await.expect("flow kept");
    assert!(disabled, "trashed: trigger off");
    // A run that fires anyway does nothing and says nothing.
    x.f.engine.clear();
    let out = x.fire(wb).await;
    assert_eq!(
        out.state,
        RunState::Success,
        "skipped is not a failure: {out:?}"
    );
    assert!(x.f.engine.log().is_empty());
    assert_eq!(x.notified(), 0);
    let (s, _) = call("POST", format!("/{wb}/restore")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (disabled, next) = x.trigger(wb).await.unwrap();
    assert!(
        !disabled && next.is_some(),
        "restored: same schedule, on again"
    );
    // Permanent delete removes the flow and its trigger.
    call("POST", format!("/{wb}/trash")).await;
    let (s, _) = call("DELETE", format!("/{wb}")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(x.flow(wb).await.is_none());
    assert!(x.trigger(wb).await.is_none());
    // A run fired after the delete is skipped, with no email.
    let out = x.fire(wb).await;
    assert_eq!(out.state, RunState::Success, "{out:?}");
    assert_eq!(x.notified(), 0);
}

#[tokio::test]
async fn a_paused_schedule_stays_paused_through_trash_and_restore() {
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
    let (disabled, _) = x.trigger(wb).await.unwrap();
    assert!(disabled, "restore must not resume what an admin paused");
}

#[tokio::test]
async fn switching_to_on_open_removes_the_flow() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    assert!(x.flow(wb).await.is_some());
    let (s, v) =
        x.f.put_refresh(
            wb,
            &x.f.owner_tok,
            json!({ "mode": "on_open", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(x.flow(wb).await.is_none());
    assert!(x.trigger(wb).await.is_none());
}

#[tokio::test]
async fn a_blocked_workspace_refuses_a_new_schedule_and_leaves_an_existing_flow_alone() {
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
    assert!(x.flow(fresh).await.is_none());
    // The existing one keeps its flow and trigger, and can still be paused.
    let (disabled, next) = x.trigger(existing).await.unwrap();
    assert!(!disabled && next.is_some());
    let mut paused = daily_hcm();
    paused["enabled"] = json!(false);
    let (s, v) = x.f.put_refresh(existing, &x.f.owner_tok, paused).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

/// Berlin 02:30 does not exist on 2027-03-28 (02:00 → 03:00) and happens twice on 2027-10-31.
#[tokio::test]
async fn europe_berlin_0230_follows_the_scheduler_across_both_dst_changes() {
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
    let (_, source, _) = x.flow(wb).await.unwrap();
    let flow = egret_workflow::spec::parse(&source).expect("the stored source parses");
    let trigger =
        egret_workflow::trigger::schedule::ScheduleTrigger::resolve(&flow.triggers[0]).unwrap();
    // `ticks_through` is plain sync code: a tokio timeout cannot stop it, so it runs on its own
    // thread and the test gives up on it after `HANG`.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let day =
            |a: &str, b: &str| trigger.ticks_through(a.parse().unwrap(), b.parse().unwrap(), 10);
        let _ = tx.send([
            day("2027-03-27T00:00:00Z", "2027-03-27T22:59:59Z"),
            day("2027-03-27T23:00:00Z", "2027-03-28T21:59:59Z"),
            day("2027-03-28T22:00:00Z", "2027-03-29T21:59:59Z"),
            day("2027-10-30T22:00:00Z", "2027-10-31T22:59:59Z"),
        ]);
    });
    let [before, spring, after, fall] = rx
        .recv_timeout(HANG)
        .unwrap_or_else(|_| panic!("the scheduler's tick walk did not finish within {HANG:?}"));
    // Spring forward: 02:30 does not exist on the 28th and the shared scheduler (Kestra's
    // semantics) skips that one day; the day before and after fire once.
    assert_eq!(before, (1, false));
    assert_eq!(spring, (0, false));
    assert_eq!(after, (1, false));
    // Fall back (2027-10-31, 02:30 happens twice): the scheduler fires at both. A second run
    // is a harmless re-validation (one point per run, advisory lock), a skipped day is not.
    assert_eq!(fall, (2, false));
}

/// The flow is named by the workbook's id, so a rename (or a same-named workbook elsewhere)
/// can never reach another workbook's flow.
#[tokio::test]
async fn each_workbook_has_its_own_flow_named_by_its_id() {
    let x = sx().await;
    let a = x.scheduled_workbook().await;
    let b = x.scheduled_workbook().await;
    let (id_a, ..) = x.flow(a).await.unwrap();
    let (id_b, ..) = x.flow(b).await.unwrap();
    assert_ne!(id_a, id_b);
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow.flows WHERE flow_id = ANY($1) AND namespace = 'egret.sheets'",
    )
    .bind(vec![format!("refresh-{a}"), format!("refresh-{b}")])
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 2);
}
