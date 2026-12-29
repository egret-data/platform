//! Airflow A1 Task 4: the scheduled refresh checks the owner's access before every attempt, and
//! never sleeps in a retry. DB-gated, using the S4 fixture of `common`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::Utc;
use common::*;
use egret_analytics_api::{AfterRun, RefreshOutcome, ScheduledRun, SheetRefreshPort};
use egret_automation::sheet_refresh::runner::{tick_once, RunnerOptions};
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_core::Error;
use egret_sheets::dto::RefreshStatus;
use egret_sheets::refresh::schedule::{ScheduledRefresh, SheetNotifier, OWNER_NO_ACCESS};
use serde_json::{json, Value};
use tokio::sync::Notify;
use uuid::Uuid;

type Call = (Uuid, Uuid, Uuid, String, RefreshStatus);

#[derive(Default)]
struct FakeNotifier {
    calls: Mutex<Vec<Call>>,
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
        Ok(())
    }
}

struct Sx {
    f: Fixture,
    ws: Uuid,
    notifier: Arc<FakeNotifier>,
    port: Arc<ScheduledRefresh>,
}

async fn build_sx(f: Fixture, notifier: Arc<FakeNotifier>) -> Sx {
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
    let n = Arc::new(FakeNotifier::default());
    let nb = n.clone();
    let f = fixture_with(move |st| {
        let db = st.db.clone();
        st.sheets.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db)));
        st.sheets.notifier = Some(nb);
    })
    .await;
    build_sx(f, n).await
}

async fn sx_fresh() -> Sx {
    let n = Arc::new(FakeNotifier::default());
    let nb = n.clone();
    let f = fixture_fresh_with(move |st| {
        let db = st.db.clone();
        st.sheets.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db)));
        st.sheets.notifier = Some(nb);
    })
    .await;
    build_sx(f, n).await
}

fn daily(enabled: bool) -> Value {
    json!({ "mode": "scheduled", "enabled": enabled, "schedule": {
        "cadence": "daily", "minute": 0, "hour": 8, "weekday": null,
        "timezone": "Asia/Ho_Chi_Minh" } })
}

impl Sx {
    async fn scheduled_workbook(&self) -> Uuid {
        let wb = self.f.workbook(&[("t1", "orders")]).await;
        let (s, v) = self.f.put_refresh(wb, &self.f.owner_tok, daily(true)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        wb
    }

    async fn fire(&self, wb: Uuid, attempt: u8) -> Result<RefreshOutcome, String> {
        tokio::time::timeout(
            Duration::from_secs(30),
            self.port.run_scheduled(
                self.ws,
                wb,
                ScheduledRun {
                    fired_at: Utc::now(),
                    attempt,
                },
            ),
        )
        .await
        .expect("the scheduled run finished in 30 s")
    }

    fn notified(&self) -> usize {
        self.notifier.calls.lock().unwrap().len()
    }

    async fn demote_owner(&self) {
        sqlx::query(
            "UPDATE access_grants SET role_id = (SELECT id FROM roles \
                    WHERE scope = 'workspace' AND name = 'ws_viewer') \
              WHERE principal_type = 'user' AND principal_id = $1 \
                AND scope_type = 'workspace' AND scope_id = $2",
        )
        .bind(self.f.owner)
        .bind(self.ws)
        .execute(&self.f.db.pool)
        .await
        .unwrap();
    }

    async fn restore_owner(&self) {
        sqlx::query(
            "UPDATE access_grants SET role_id = (SELECT id FROM roles \
                    WHERE scope = 'workspace' AND name = 'ws_editor') \
              WHERE principal_type = 'user' AND principal_id = $1 \
                AND scope_type = 'workspace' AND scope_id = $2",
        )
        .bind(self.f.owner)
        .bind(self.ws)
        .execute(&self.f.db.pool)
        .await
        .unwrap();
    }

    async fn policy(&self, wb: Uuid) -> (bool, Option<Value>, Option<String>) {
        let (enabled, status, point_at): (bool, Option<Value>, Option<chrono::DateTime<Utc>>) =
            sqlx::query_as(
                "SELECT enabled, status, point_at FROM sheets.refresh_policies \
              WHERE workbook_id = $1",
            )
            .bind(wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap();
        (enabled, status, point_at.map(|t| t.to_rfc3339()))
    }
}

/// Run one attempt whose every tab times out, by pausing tokio's clock once the count is held
/// and moving it past the 60 s tab timeout.
async fn timeout_fire(x: &Sx, wb: Uuid, attempt: u8) -> (RefreshOutcome, Duration) {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *x.f.engine.hold_count.lock().unwrap() = Some((entered.clone(), release));
    let port = x.port.clone();
    let ws = x.ws;
    let handle = tokio::spawn(async move {
        port.run_scheduled(
            ws,
            wb,
            ScheduledRun {
                fired_at: Utc::now(),
                attempt,
            },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("the count started");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    let t0 = Instant::now();
    let out = handle
        .await
        .expect("the run task finished")
        .expect("the run returned");
    let elapsed = t0.elapsed();
    (out, elapsed)
}

#[tokio::test]
async fn demoted_owner_pauses_and_runs_no_query() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    x.demote_owner().await;
    x.f.engine.clear();
    x.f.drain_audit().await;
    let out = x.fire(wb, 1).await.unwrap();
    assert_eq!(out.state, "failed");
    assert_eq!(out.failed_tabs, vec![OWNER_NO_ACCESS.to_string()]);
    assert_eq!(out.after, AfterRun::Stop);
    assert!(
        x.f.engine.log().is_empty(),
        "not one query: {:?}",
        x.f.engine.log()
    );
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(false));
    assert_eq!(v["status"]["state"], json!("failed"));
    assert_eq!(v["status"]["tabs"][0]["code"], json!("owner_no_access"));
    assert_eq!(v["point_at"], before["point_at"], "the point is unchanged");
    assert_eq!(v["next_run_at"], Value::Null);
    let events = x.f.drain_audit().await;
    assert_eq!(events.len(), 1, "{events:?}");
    let d = sheet_mutation(&events, "sheet.refresh_paused", wb).expect("the pause audit event");
    assert_eq!(d["code"], json!("owner_no_access"));
    assert_eq!(x.notified(), 0, "no email");
}

#[tokio::test]
async fn owner_denied_on_the_workbook_or_its_folder() {
    let x = sx().await;
    let wb_obj = x.scheduled_workbook().await;
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
         SELECT 'user', $1, r.id, 'object', 'sheet', $2, 'deny' FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(x.f.owner)
    .bind(wb_obj)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let wb_folder = x.scheduled_workbook().await;
    let folder: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name, created_by) \
         VALUES ($1, 'sheet', $2, $3) RETURNING id",
    )
    .bind(x.ws)
    .bind(format!("f {}", Uuid::new_v4().simple()))
    .bind(x.f.owner)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE sheets.workbooks SET folder_id = $2 WHERE id = $1")
        .bind(wb_folder)
        .bind(folder)
        .execute(&x.f.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            effect, granted_by) \
         SELECT 'user', $1, r.id, 'object', 'folder', $2, 'deny', $1 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(x.f.owner)
    .bind(folder)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    x.f.engine.clear();
    x.f.drain_audit().await;
    for wb in [wb_obj, wb_folder] {
        let out = x.fire(wb, 1).await.unwrap();
        assert_eq!(out.state, "failed", "{wb}");
        assert_eq!(out.failed_tabs, vec![OWNER_NO_ACCESS.to_string()]);
        assert_eq!(out.after, AfterRun::Stop);
        assert!(x.f.engine.log().is_empty(), "{:?}", x.f.engine.log());
        let (s, v) = x.f.get_refresh(wb, &x.f.admin_tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["enabled"], json!(false));
        assert_eq!(v["status"]["tabs"][0]["code"], json!("owner_no_access"));
        let events = x.f.drain_audit().await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(sheet_mutation(&events, "sheet.refresh_paused", wb).is_some());
    }
    assert_eq!(x.notified(), 0);
}

#[tokio::test]
async fn access_lost_between_attempts_stops_the_retry() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (out1, _) = timeout_fire(&x, wb, 1).await;
    assert_eq!(out1.after, AfterRun::RetryAfter(Duration::from_secs(300)));
    assert_eq!(x.notified(), 0);
    x.demote_owner().await;
    x.f.engine.clear();
    x.f.drain_audit().await;
    let out2 = x.fire(wb, 2).await.unwrap();
    assert_eq!(out2.state, "failed");
    assert_eq!(out2.failed_tabs, vec![OWNER_NO_ACCESS.to_string()]);
    assert_eq!(out2.after, AfterRun::Stop);
    assert!(x.f.engine.log().is_empty());
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(false));
    assert_eq!(v["status"]["tabs"][0]["code"], json!("owner_no_access"));
    assert_eq!(x.notified(), 0);
    assert_eq!(x.f.drain_audit().await.len(), 1);
}

struct ErrPdp;

#[async_trait]
impl egret_core::authz::Pdp for ErrPdp {
    async fn authorize(
        &self,
        _subject: &egret_core::authz::Subject,
        _action: &str,
        _resource: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        Err(Error::Internal(anyhow::anyhow!("pdp down")))
    }
}

#[tokio::test]
async fn a_pdp_error_does_not_pause() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let before = x.policy(wb).await;
    x.f.engine.clear();
    let mut st = x.f.state.clone();
    st.pdp = Arc::new(ErrPdp);
    let port = Arc::new(ScheduledRefresh::new(st));
    let out = port
        .run_scheduled(
            x.ws,
            wb,
            ScheduledRun {
                fired_at: Utc::now(),
                attempt: 1,
            },
        )
        .await;
    assert!(out.is_err(), "a PDP error must be an Err, got {out:?}");
    assert!(x.f.engine.log().is_empty());
    assert_eq!(
        x.policy(wb).await,
        before,
        "still enabled, no status written"
    );
}

#[tokio::test]
async fn a_database_error_does_not_pause() {
    let x = sx_fresh().await;
    let wb = x.scheduled_workbook().await;
    let before = x.policy(wb).await;
    x.f.engine.clear();
    // Break the owner lookup: `for_user` reads `users`.
    sqlx::query("ALTER TABLE users RENAME TO users_hidden")
        .execute(&x.f.db.pool)
        .await
        .unwrap();
    let out = x.fire(wb, 1).await;
    assert!(out.is_err(), "a database error must be an Err, got {out:?}");
    assert!(x.f.engine.log().is_empty());
    assert_eq!(
        x.policy(wb).await,
        before,
        "still enabled, no status written"
    );
}

#[tokio::test]
async fn restored_owner_can_be_resumed() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    x.demote_owner().await;
    let paused = x.fire(wb, 1).await.unwrap();
    assert_eq!(paused.after, AfterRun::Stop);
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(false));
    x.restore_owner().await;
    let (s, v) = x.f.put_refresh(wb, &x.f.owner_tok, daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(true));
    x.f.engine.set_snapshot(Snap::Id(2));
    x.f.engine.clear();
    let out = x.fire(wb, 1).await.unwrap();
    assert_eq!(out.state, "ok", "{out:?}");
    assert_eq!(out.after, AfterRun::Next);
    assert!(out.failed_tabs.is_empty());
    assert!(
        !x.f.engine.log().is_empty(),
        "the restored owner's run queries"
    );
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"]["state"], json!("ok"));
}

#[tokio::test]
async fn a_platform_admin_owner_still_runs() {
    let x = sx().await;
    // A workbook the platform admin owns.
    let doc = json!({ "schema": 1, "active_tab": "t1",
        "tabs": [ x.f.tab("t1", "orders") ] });
    let (s, v) =
        x.f.call(
            "POST",
            "",
            &x.f.admin_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
    let (s, v) = x.f.put_refresh(wb, &x.f.admin_tok, daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin' \
         ON CONFLICT DO NOTHING",
    )
    .bind(x.f.admin)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let pdp = egret_auth::pdp::CedarPdp::build(x.f.db.clone(), &egret_events::EventBus::new())
        .await
        .unwrap();
    let mut st = x.f.state.clone();
    st.pdp = Arc::new(pdp);
    let port = Arc::new(ScheduledRefresh::new(st));
    x.f.engine.clear();
    let out = port
        .run_scheduled(
            x.ws,
            wb,
            ScheduledRun {
                fired_at: Utc::now(),
                attempt: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(out.state, "ok", "{out:?}");
    assert_eq!(out.after, AfterRun::Next);
}

#[tokio::test]
async fn sheets_switched_off_skips_and_keeps_the_schedule() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let before = x.policy(wb).await;
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) \
         VALUES ($1, 'sheets', false) \
         ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = false",
    )
    .bind(x.ws)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    x.f.engine.clear();
    x.f.drain_audit().await;
    let out = x.fire(wb, 1).await.unwrap();
    assert_eq!(out.state, "skipped");
    assert_eq!(out.after, AfterRun::Next);
    assert!(x.f.engine.log().is_empty());
    assert_eq!(x.notified(), 0);
    assert_eq!(x.policy(wb).await, before, "the schedule is kept");
    assert!(x.f.drain_audit().await.is_empty());
}

#[tokio::test]
async fn first_timeout_asks_for_a_retry_and_sends_no_email() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    let (out, elapsed) = timeout_fire(&x, wb, 1).await;
    assert_eq!(out.state, "failed");
    assert_eq!(out.failed_tabs, vec!["t1".to_string()]);
    assert_eq!(out.after, AfterRun::RetryAfter(Duration::from_secs(300)));
    assert!(elapsed < Duration::from_secs(1), "returned in {elapsed:?}");
    assert_eq!(x.notified(), 0, "a first timeout sends no email");
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"]["state"], json!("failed"));
    assert_eq!(v["status"]["tabs"][0]["code"], json!("engine_timeout"));
    assert_eq!(v["point_at"], before["point_at"]);
    assert_eq!(v["enabled"], json!(true));
}

#[tokio::test]
async fn second_timeout_emails_once() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (out, _) = timeout_fire(&x, wb, 2).await;
    assert_eq!(out.state, "failed");
    assert_eq!(out.after, AfterRun::Next);
    assert_eq!(x.notified(), 1, "the second timeout emails once");
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"]["tabs"][0]["code"], json!("engine_timeout"));
    assert_eq!(v["enabled"], json!(true));
}

#[tokio::test]
async fn mixed_failures_are_not_retried() {
    let x = sx().await;
    let wb = x.f.workbook(&[("t1", "orders"), ("t2", "users")]).await;
    let (s, v) = x.f.put_refresh(wb, &x.f.owner_tok, daily(true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    *x.f.engine.fail_count.lock().unwrap() = Some(("users".into(), Error::Forbidden));
    let (out, _) = timeout_fire(&x, wb, 1).await;
    assert_eq!(out.state, "failed");
    assert_eq!(out.after, AfterRun::Next, "a mixed failure is not retried");
    assert_eq!(x.notified(), 1);
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(true));
    let codes: Vec<&str> = v["status"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"engine_timeout"), "{v}");
    assert!(codes.contains(&"source_forbidden"), "{v}");
}

#[tokio::test]
async fn lost_source_fails_but_stays_scheduled() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (_, before) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    *x.f.engine.fail_count.lock().unwrap() = Some(("orders".into(), Error::Forbidden));
    let out = x.fire(wb, 1).await.unwrap();
    assert_eq!(out.state, "failed");
    assert_eq!(out.failed_tabs, vec!["t1".to_string()]);
    assert_eq!(out.after, AfterRun::Next);
    assert_eq!(x.notified(), 1);
    let (s, v) = x.f.get_refresh(wb, &x.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(true), "a lost source stays scheduled");
    assert_eq!(v["status"]["tabs"][0]["code"], json!("source_forbidden"));
    assert_eq!(v["point_at"], before["point_at"]);
}

fn tick_opts() -> RunnerOptions {
    RunnerOptions {
        tick: Duration::from_millis(20),
        concurrency: 4,
        lease: Duration::from_secs(120),
        renew_every: Duration::from_secs(1),
        max_late: Duration::from_secs(30 * 60),
    }
}

#[tokio::test]
async fn a_retry_skipped_as_late_sends_the_failure_mail() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (out, _) = timeout_fire(&x, wb, 1).await;
    assert_eq!(out.after, AfterRun::RetryAfter(Duration::from_secs(300)));
    assert_eq!(x.notified(), 0, "the first timeout sends no email");
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET attempt = 2, \
                retry_at = now() - interval '31 minutes', claim_token = NULL, lease_until = NULL \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let port: Arc<dyn SheetRefreshPort> = x.port.clone();
    let n = tick_once(&x.f.db, port, tick_opts()).await;
    assert_eq!(n, 0, "the late retry is skipped");
    assert_eq!(
        x.notified(),
        1,
        "the deferred failure mail is sent when the retry is given up"
    );
    let calls = x.notifier.calls.lock().unwrap();
    assert_eq!(calls[0].4.tabs[0].code, "engine_timeout");
    drop(calls);
    let (attempt, retry_at, next, enabled): (
        i16,
        Option<chrono::DateTime<Utc>>,
        Option<chrono::DateTime<Utc>>,
        bool,
    ) = sqlx::query_as(
        "SELECT attempt, retry_at, next_run_at, enabled FROM automation.sheet_refreshes \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert_eq!(attempt, 1);
    assert!(retry_at.is_none());
    assert!(next.unwrap() > Utc::now());
    assert!(enabled);
}

#[tokio::test]
async fn an_edit_that_abandons_the_retry_sends_the_failure_mail() {
    let x = sx().await;
    let wb = x.scheduled_workbook().await;
    let (out, _) = timeout_fire(&x, wb, 1).await;
    assert_eq!(out.after, AfterRun::RetryAfter(Duration::from_secs(300)));
    assert_eq!(x.notified(), 0, "the first timeout sends no email");
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET attempt = 2, \
                retry_at = now() + interval '300 seconds' WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let mut edited = daily(true);
    edited["schedule"]["hour"] = json!(9);
    let (s, v) = x.f.put_refresh(wb, &x.f.owner_tok, edited).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        x.notified(),
        1,
        "the deferred failure mail is sent when the edit cancels the retry"
    );
    let calls = x.notifier.calls.lock().unwrap();
    assert_eq!(calls[0].4.tabs[0].code, "engine_timeout");
    drop(calls);
    let (cron, attempt, retry_at): (String, i16, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT cron, attempt, retry_at FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&x.f.db.pool)
    .await
    .unwrap();
    assert_eq!(cron, "0 9 * * *");
    assert_eq!(attempt, 1);
    assert!(retry_at.is_none());
}
