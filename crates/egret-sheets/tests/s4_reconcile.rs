//! The refresh-schedule repair loop (Airflow A1 Task 5). DB-gated, serialized on the shared
//! test database because a pass walks every workspace's policies.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use common::*;
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_sheets::refresh::reconcile::reconcile_once;
use serde_json::{json, Value};
use uuid::Uuid;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Rx {
    f: Fixture,
    ws: Uuid,
}

async fn rx() -> Rx {
    let f = fixture_with(|st| {
        let db = st.db.clone();
        st.sheets.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db)));
    })
    .await;
    sqlx::query("DELETE FROM automation.sheet_refreshes")
        .execute(&f.db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM sheets.refresh_policies")
        .execute(&f.db.pool)
        .await
        .unwrap();
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    Rx { f, ws }
}

fn sched(cadence: &str, minute: u8, hour: Option<u8>, weekday: Option<&str>, tz: &str) -> Value {
    json!({ "mode": "scheduled", "enabled": true, "schedule": {
        "cadence": cadence, "minute": minute, "hour": hour, "weekday": weekday,
        "timezone": tz } })
}

struct Row {
    cron: String,
    timezone: String,
    enabled: bool,
    next_run_at: Option<DateTime<Utc>>,
    generation: i64,
}

async fn row(f: &Fixture, wb: Uuid) -> Option<Row> {
    let r: Option<(String, String, bool, Option<DateTime<Utc>>, i64)> = sqlx::query_as(
        "SELECT cron, timezone, enabled, next_run_at, generation \
           FROM automation.sheet_refreshes WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_optional(&f.db.pool)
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

async fn scheduled(f: &Fixture, body: Value) -> Uuid {
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.put_refresh(wb, &f.owner_tok, body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    wb
}

async fn drop_row(f: &Fixture, wbs: &[Uuid]) {
    for wb in wbs {
        sqlx::query("DELETE FROM automation.sheet_refreshes WHERE workbook_id = $1")
            .bind(wb)
            .execute(&f.db.pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn creates_rows_for_every_scheduled_policy() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let hourly = scheduled(&x.f, sched("hourly", 15, None, None, "Asia/Ho_Chi_Minh")).await;
    let daily = scheduled(&x.f, sched("daily", 30, Some(2), None, "Europe/Berlin")).await;
    let weekly = scheduled(&x.f, sched("weekly", 0, Some(8), Some("mon"), "UTC")).await;
    drop_row(&x.f, &[hourly, daily, weekly]).await;
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!(
        (out.synced, out.removed, out.busy, out.failed),
        (3, 0, 0, 0)
    );
    let r = row(&x.f, hourly).await.expect("hourly row");
    assert_eq!(
        (r.cron.as_str(), r.timezone.as_str()),
        ("15 * * * *", "Asia/Ho_Chi_Minh")
    );
    let r2 = row(&x.f, daily).await.expect("daily row");
    assert_eq!(
        (r2.cron.as_str(), r2.timezone.as_str()),
        ("30 2 * * *", "Europe/Berlin")
    );
    let r3 = row(&x.f, weekly).await.expect("weekly row");
    assert_eq!(
        (r3.cron.as_str(), r3.timezone.as_str()),
        ("0 8 * * 1", "UTC")
    );
    for r in [r, r2, r3] {
        assert!(r.enabled);
        assert!(r.next_run_at.unwrap() > Utc::now());
        assert_eq!(r.generation, 1);
    }
}

#[tokio::test]
async fn a_paused_or_trashed_workbook_gets_a_disabled_row() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let paused = x.f.workbook(&[("t1", "orders")]).await;
    let mut body = sched("daily", 0, Some(8), None, "UTC");
    body["enabled"] = json!(false);
    let (s, v) = x.f.put_refresh(paused, &x.f.owner_tok, body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let trashed = scheduled(&x.f, sched("daily", 0, Some(8), None, "UTC")).await;
    let (s, v) =
        x.f.call("POST", &format!("/{trashed}/trash"), &x.f.owner_tok, None)
            .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    drop_row(&x.f, &[paused, trashed]).await;
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!((out.synced, out.failed, out.busy), (2, 0, 0));
    for wb in [paused, trashed] {
        let r = row(&x.f, wb).await.expect("disabled row");
        assert!(!r.enabled, "{wb}");
        assert_eq!(r.next_run_at, None, "{wb}");
    }
}

#[tokio::test]
async fn on_open_and_manual_get_no_row() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let on_open = x.f.workbook(&[("t1", "orders")]).await;
    let manual = x.f.workbook(&[("t1", "orders")]).await;
    let (s, v) =
        x.f.put_refresh(
            manual,
            &x.f.owner_tok,
            json!({ "mode": "manual", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // A stale row on the manual workbook is removed; on_open has no policy to visit.
    sqlx::query(
        "INSERT INTO automation.sheet_refreshes \
            (workbook_id, workspace_id, cron, timezone, enabled, next_run_at, updated_by) \
         VALUES ($1, $2, '0 0 * * *', 'UTC', true, now() + interval '1 hour', $3)",
    )
    .bind(manual)
    .bind(x.ws)
    .bind(x.f.owner)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!(
        (out.synced, out.removed, out.busy, out.failed),
        (0, 1, 0, 0)
    );
    assert!(row(&x.f, manual).await.is_none());
    assert!(row(&x.f, on_open).await.is_none());
}

#[tokio::test]
async fn second_pass_changes_nothing() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let a = scheduled(&x.f, sched("daily", 0, Some(8), None, "Asia/Ho_Chi_Minh")).await;
    let b = scheduled(&x.f, sched("hourly", 5, None, None, "UTC")).await;
    drop_row(&x.f, &[a, b]).await;
    reconcile_once(&x.f.state).await.unwrap();
    let (ra, rb) = (row(&x.f, a).await.unwrap(), row(&x.f, b).await.unwrap());
    assert_eq!((ra.generation, rb.generation), (1, 1));
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!(out.failed, 0);
    let (ra2, rb2) = (row(&x.f, a).await.unwrap(), row(&x.f, b).await.unwrap());
    assert_eq!(ra2.generation, 1, "a second pass writes nothing");
    assert_eq!(rb2.generation, 1);
    assert_eq!(ra2.cron, ra.cron);
    assert_eq!(ra2.next_run_at, ra.next_run_at);
    assert_eq!(rb2.next_run_at, rb.next_run_at);
}

#[tokio::test]
async fn repairs_a_wrong_cron() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let wb = scheduled(&x.f, sched("daily", 0, Some(8), None, "Asia/Ho_Chi_Minh")).await;
    sqlx::query(
        "UPDATE automation.sheet_refreshes SET cron = '0 0 * * *', timezone = 'UTC' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!((out.synced, out.failed), (1, 0));
    let r = row(&x.f, wb).await.unwrap();
    assert_eq!(r.cron, "0 8 * * *");
    assert_eq!(r.timezone, "Asia/Ho_Chi_Minh");
    assert_eq!(r.generation, 2, "a real repair counts as a change");
}

#[tokio::test]
async fn skips_a_policy_that_is_being_saved() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let wb = scheduled(&x.f, sched("daily", 0, Some(8), None, "UTC")).await;
    sqlx::query("UPDATE automation.sheet_refreshes SET cron = '0 0 * * *' WHERE workbook_id = $1")
        .bind(wb)
        .execute(&x.f.db.pool)
        .await
        .unwrap();
    let mut tx = x.f.db.pool.begin().await.unwrap();
    let _locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT workbook_id FROM sheets.refresh_policies WHERE workbook_id = $1 FOR UPDATE",
    )
    .bind(wb)
    .fetch_optional(&mut *tx)
    .await
    .unwrap();
    let out = tokio::time::timeout(Duration::from_secs(1), reconcile_once(&x.f.state))
        .await
        .expect("reconcile must skip the locked row, not wait for it")
        .unwrap();
    assert_eq!((out.synced, out.busy), (0, 1), "{out:?}");
    let r = row(&x.f, wb).await.unwrap();
    assert_eq!(
        r.cron, "0 0 * * *",
        "nothing overwritten while the save holds the row"
    );
    tx.rollback().await.unwrap();
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!((out.synced, out.busy), (1, 0));
    assert_eq!(row(&x.f, wb).await.unwrap().cron, "0 8 * * *");
}

#[tokio::test]
async fn one_bad_zone_does_not_stop_others() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let good = scheduled(&x.f, sched("daily", 0, Some(8), None, "Asia/Ho_Chi_Minh")).await;
    let bad = scheduled(&x.f, sched("daily", 0, Some(8), None, "UTC")).await;
    sqlx::query(
        "UPDATE sheets.refresh_policies SET schedule = \
           jsonb_set(schedule, '{timezone}', '\"Mars/Base\"'::jsonb) WHERE workbook_id = $1",
    )
    .bind(bad)
    .execute(&x.f.db.pool)
    .await
    .unwrap();
    drop_row(&x.f, &[good, bad]).await;
    let out = reconcile_once(&x.f.state).await.unwrap();
    assert_eq!((out.synced, out.failed), (1, 1), "{out:?}");
    let r = row(&x.f, good).await.expect("the good row is created");
    assert_eq!(r.timezone, "Asia/Ho_Chi_Minh");
    assert!(row(&x.f, bad).await.is_none());
}

#[tokio::test]
async fn two_replicas_one_pass() {
    let _g = DB_LOCK.lock().await;
    let x = rx().await;
    let mut wbs = Vec::new();
    for _ in 0..3 {
        wbs.push(scheduled(&x.f, sched("daily", 0, Some(8), None, "UTC")).await);
    }
    drop_row(&x.f, &wbs).await;
    // While one replica holds the advisory lock, a second pass is a quick no-op.
    let mut conn = x.f.db.pool.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(hashtext('sheets.refresh.reconcile'))")
        .execute(&mut *conn)
        .await
        .unwrap();
    let skipped = tokio::time::timeout(Duration::from_secs(1), reconcile_once(&x.f.state))
        .await
        .expect("a second pass must not wait on the advisory lock")
        .unwrap();
    assert_eq!((skipped.synced, skipped.removed), (0, 0));
    assert!(row(&x.f, wbs[0]).await.is_none());
    let _: bool =
        sqlx::query_scalar("SELECT pg_advisory_unlock(hashtext('sheets.refresh.reconcile'))")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    drop(conn);
    // Two replicas racing: one pass creates the rows, the other changes nothing.
    let (a, b) = tokio::join!(reconcile_once(&x.f.state), reconcile_once(&x.f.state));
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!((a.failed, b.failed, a.removed, b.removed), (0, 0, 0, 0));
    assert!(a.synced + b.synced >= 3, "{a:?} {b:?}");
    for wb in wbs {
        let r = row(&x.f, wb).await.expect("row created once");
        assert_eq!(
            r.generation, 1,
            "a second pass must not bump the generation"
        );
    }
}
