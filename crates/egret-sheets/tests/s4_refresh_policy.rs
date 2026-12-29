//! S4 B3: the refresh policy (spec §4.1–§4.2, §7.1). DB-gated.

mod common;

use axum::http::StatusCode;
use common::*;
use egret_sheets::refresh::policy::{schedule_to_cron, validate_schedule};
use egret_sheets::{Cadence, RefreshSchedule, Weekday};
use serde_json::{json, Value};
use uuid::Uuid;

fn sched(cadence: &str, minute: i64, hour: Value, weekday: Value, tz: &str) -> Value {
    json!({ "cadence": cadence, "minute": minute, "hour": hour, "weekday": weekday, "timezone": tz })
}

fn daily() -> Value {
    sched("daily", 0, json!(8), Value::Null, "Asia/Ho_Chi_Minh")
}

fn scheduled(schedule: Value, enabled: bool) -> Value {
    json!({ "mode": "scheduled", "schedule": schedule, "enabled": enabled })
}

#[test]
fn cron_golden_table() {
    let s = |cadence, minute, hour, weekday| RefreshSchedule {
        cadence,
        minute,
        hour,
        weekday,
        timezone: "UTC".into(),
    };
    assert_eq!(
        schedule_to_cron(&s(Cadence::Hourly, 15, None, None)).unwrap(),
        "15 * * * *"
    );
    assert_eq!(
        schedule_to_cron(&s(Cadence::Daily, 0, Some(8), None)).unwrap(),
        "0 8 * * *"
    );
    assert_eq!(
        schedule_to_cron(&s(Cadence::Weekly, 30, Some(7), Some(Weekday::Sun))).unwrap(),
        "30 7 * * 0"
    );
    assert_eq!(
        schedule_to_cron(&s(Cadence::Weekly, 0, Some(0), Some(Weekday::Mon))).unwrap(),
        "0 0 * * 1"
    );
    assert_eq!(
        schedule_to_cron(&s(Cadence::Weekly, 59, Some(23), Some(Weekday::Sat))).unwrap(),
        "59 23 * * 6"
    );
}

#[test]
fn validate_names_the_bad_field() {
    let base = |c, m, h, w, tz: &str| RefreshSchedule {
        cadence: c,
        minute: m,
        hour: h,
        weekday: w,
        timezone: tz.into(),
    };
    let field = |s: RefreshSchedule| validate_schedule(&s).unwrap_err().to_string();
    assert!(field(base(Cadence::Hourly, 60, None, None, "UTC")).contains("schedule.minute"));
    assert!(field(base(Cadence::Daily, 0, Some(24), None, "UTC")).contains("schedule.hour"));
    assert!(field(base(Cadence::Daily, 0, None, None, "UTC")).contains("schedule.hour"));
    assert!(field(base(Cadence::Weekly, 0, Some(1), None, "UTC")).contains("schedule.weekday"));
    assert!(field(base(Cadence::Hourly, 0, None, None, "Mars/Base")).contains("schedule.timezone"));
    assert!(validate_schedule(&base(Cadence::Hourly, 59, None, None, "Asia/Ho_Chi_Minh")).is_ok());
}

#[tokio::test]
async fn an_editor_who_is_not_the_owner_cannot_set_a_schedule() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f
        .put_refresh(wb, &f.editor_tok, scheduled(daily(), true))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("not_owner"));
    let (s, v) = f.get_refresh(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["mode"], json!("on_open"));
    assert_eq!(v["can_edit_schedule"], json!(false));
}

#[tokio::test]
async fn the_owner_sets_a_schedule_and_it_is_audited_without_the_time() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.drain_audit().await;
    let (s, v) = f
        .put_refresh(wb, &f.owner_tok, scheduled(daily(), true))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["mode"], json!("scheduled"));
    assert_eq!(v["schedule"]["hour"], json!(8));
    assert_eq!(v["enabled"], json!(true));
    assert_eq!(v["can_edit_schedule"], json!(true));
    assert_eq!(v["owner_id"], json!(f.owner));
    assert!(v["point_at"].is_string(), "a point is taken at once: {v}");
    assert_eq!(v["next_run_at"], Value::Null, "B4 installs the flow");
    let events = f.drain_audit().await;
    let d = sheet_mutation(&events, "sheet.refresh_settings", wb).expect("settings audit");
    assert_eq!(d["mode"], json!("scheduled"));
    assert_eq!(d["cadence"], json!("daily"));
    assert_eq!(d["enabled"], json!(true));
    assert!(
        d.get("schedule").is_none() && d.get("timezone").is_none(),
        "{d}"
    );
}

#[tokio::test]
async fn a_workspace_admin_can_only_pause() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f
        .put_refresh(wb, &f.owner_tok, scheduled(daily(), true))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Pause only: 200.
    let (s, v) = f
        .put_refresh(wb, &f.admin_tok, scheduled(daily(), false))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], json!(false));
    assert_eq!(v["schedule"]["hour"], json!(8));
    // A schedule change: 403.
    let other = sched("daily", 0, json!(9), Value::Null, "Asia/Ho_Chi_Minh");
    let (s, v) = f
        .put_refresh(wb, &f.admin_tok, scheduled(other, false))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("not_owner"));
    // Resuming is the owner's: 403 for the admin.
    let (s, v) = f
        .put_refresh(wb, &f.admin_tok, scheduled(daily(), true))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    // Switching the mode away from `scheduled` is a schedule change too.
    let (s, _) = f
        .put_refresh(
            wb,
            &f.admin_tok,
            json!({ "mode": "manual", "schedule": null, "enabled": false }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (_, v) = f.get_refresh(wb, &f.owner_tok).await;
    assert_eq!(v["mode"], json!("scheduled"));
    assert_eq!(v["enabled"], json!(false));
}

#[tokio::test]
async fn an_editor_may_switch_between_on_open_and_manual() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f
        .put_refresh(
            wb,
            &f.editor_tok,
            json!({ "mode": "manual", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["mode"], json!("manual"));
    assert!(v["point_at"].is_string());
    // A reader may not.
    let (s, _) = f
        .put_refresh(
            wb,
            &f.viewer_tok,
            json!({ "mode": "on_open", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn invalid_policies_are_400_and_name_the_field() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({ "mode": "scheduled", "schedule": null, "enabled": true }),
            "schedule",
        ),
        (
            scheduled(sched("hourly", 60, Value::Null, Value::Null, "UTC"), true),
            "schedule.minute",
        ),
        (
            scheduled(sched("daily", 0, json!(24), Value::Null, "UTC"), true),
            "schedule.hour",
        ),
        (
            scheduled(sched("weekly", 0, json!(8), Value::Null, "UTC"), true),
            "schedule.weekday",
        ),
        (
            scheduled(sched("daily", 0, json!(8), Value::Null, "Mars/Base"), true),
            "schedule.timezone",
        ),
        (
            json!({ "mode": "manual", "schedule": daily(), "enabled": true }),
            "schedule",
        ),
    ];
    for (body, field) in cases {
        let (s, v) = f.put_refresh(wb, &f.owner_tok, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert_eq!(v["details"]["field"], json!(field), "{body}: {v}");
    }
    let (_, v) = f.get_refresh(wb, &f.owner_tok).await;
    assert_eq!(v["mode"], json!("on_open"), "a refused PUT stores nothing");
}

#[tokio::test]
async fn switching_to_on_open_deletes_the_point() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.refresh_policies WHERE workbook_id = $1 AND point IS NOT NULL",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
    let (s, v) = f
        .put_refresh(
            wb,
            &f.owner_tok,
            json!({ "mode": "on_open", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["mode"], json!("on_open"));
    assert_eq!(v["point_at"], Value::Null);
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.refresh_policies WHERE workbook_id = $1 AND point IS NOT NULL",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 0);
    let (_, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(open["refresh_mode"], json!("on_open"));
    assert_eq!(open["point_at"], Value::Null);
}

#[tokio::test]
async fn a_failing_tab_keeps_the_old_point_and_stores_failed_with_per_tab_codes() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders"), ("t2", "customers")]).await;
    f.set_manual(wb).await;
    let (_, before) = f.get_refresh(wb, &f.owner_tok).await;
    let point_at = before["point_at"].clone();
    assert!(point_at.is_string());
    f.engine.set_snapshot(Snap::Id(7));
    *f.engine.fail_count.lock().unwrap() = Some((
        "customers".into(),
        egret_core::Error::Internal(anyhow::anyhow!("TrinoException: line 1:30 secret detail")),
    ));
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(status["state"], json!("failed"));
    assert_eq!(status["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(status["tabs"][0]["key"], json!("t2"));
    assert_eq!(status["tabs"][0]["code"], json!("engine_error"));
    let text = status.to_string();
    assert!(
        !text.contains("TrinoException") && !text.contains("secret detail"),
        "{text}"
    );
    // The old point stays.
    let (_, after) = f.get_refresh(wb, &f.owner_tok).await;
    assert_eq!(after["point_at"], point_at);
    assert_eq!(after["status"]["state"], json!("failed"));
    // The audit row names the failed tab key and nothing else about it.
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).unwrap();
    assert_eq!(d["status"], json!("failed"));
    assert_eq!(d["failed_tabs"], json!(["t2"]));
    assert!(!d.to_string().contains("secret"));
    // A reader sees the status on the workbook without engine text.
    let (s, wbv) = f.call("GET", &format!("/{wb}"), &f.viewer_tok, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(wbv["refresh_status"]["state"], json!("failed"));
    assert!(!wbv.to_string().contains("TrinoException"));
    // A viewer still opens the old point.
    f.engine.clear();
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(open["point_at"], point_at);
    // The fix lets the next run through and the status clears.
    *f.engine.fail_count.lock().unwrap() = None;
    let (_, status) = f.run(wb, &f.editor_tok).await;
    assert_eq!(status["state"], json!("ok"));
    let (_, wbv) = f.call("GET", &format!("/{wb}"), &f.viewer_tok, None).await;
    assert_eq!(wbv["refresh_status"]["state"], json!("ok"));
}

#[tokio::test]
async fn a_tab_the_caller_cannot_read_is_source_forbidden() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    *f.engine.fail_count.lock().unwrap() = Some(("orders".into(), egret_core::Error::Forbidden));
    let (s, status) = f.run(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(status["tabs"][0]["code"], json!("source_forbidden"));
}

#[tokio::test]
async fn the_workbook_of_an_on_open_policy_shows_no_refresh_status() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.call("GET", &format!("/{wb}"), &f.viewer_tok, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["refresh_status"], Value::Null);
}

#[tokio::test]
async fn duplicate_copies_no_policy_and_restore_leaves_it_alone() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    let (s, copy) = f
        .call(
            "POST",
            &format!("/{wb}/duplicate"),
            &f.owner_tok,
            Some(json!({"name": "Copy"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{copy}");
    let copy_id = Uuid::parse_str(copy["id"].as_str().unwrap()).unwrap();
    let (_, v) = f.get_refresh(copy_id, &f.owner_tok).await;
    assert_eq!(v["mode"], json!("on_open"));
    // Restoring an old version leaves the original's policy as it was.
    let (_, before) = f.get_refresh(wb, &f.owner_tok).await;
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/versions/1/restore"),
            &f.owner_tok,
            None,
        )
        .await;
    assert!(s.is_success(), "{v}");
    let (_, after) = f.get_refresh(wb, &f.owner_tok).await;
    assert_eq!(after, before);
}

#[tokio::test]
async fn the_sheets_managed_by_value_is_refused_by_the_flows_table() {
    let f = fixture().await;
    // 0319 narrows `flows_managed_by_check` back to ('dbt', 'release') after S4.
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let refused = sqlx::query(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by, created_by) \
         VALUES ($1, 'egret.sheets', $2, '', '{}'::jsonb, 'sheets', $3)",
    )
    .bind(ws)
    .bind(format!("refresh-{}", Uuid::new_v4()))
    .bind(f.owner)
    .execute(&f.db.pool)
    .await;
    assert!(
        refused.is_err(),
        "managed_by = 'sheets' must be refused: {refused:?}"
    );
}
