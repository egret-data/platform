//! QA follow-ups of S4 B3 (refresh policy and run): the flow owner, the pool during a run, a
//! lost update on the policy, a run that stores nothing, and what a reader may see of a failed
//! run. DB-gated.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use common::*;
use egret_core::Error;
use egret_workflow::managed::SheetFlows;
use serde_json::{json, Value};
use tokio::sync::Notify;
use uuid::Uuid;

fn daily(hour: u32, enabled: bool) -> Value {
    json!({ "mode": "scheduled", "enabled": enabled, "schedule": {
        "cadence": "daily", "minute": 0, "hour": hour, "weekday": null,
        "timezone": "Asia/Ho_Chi_Minh" } })
}

async fn ws_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// F1 (S3-1): the hidden flow belongs to the workbook's owner, whoever last changed the policy.
#[tokio::test]
async fn an_admins_pause_leaves_the_flow_with_the_owner() {
    let f = fixture_with(|st| {
        st.sheets.refresh_flow = Some(Arc::new(SheetFlows::new(st.db.clone())));
    })
    .await;
    let ws = ws_id(&f).await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.put_refresh(wb, &f.owner_tok, daily(8, true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = f.put_refresh(wb, &f.admin_tok, daily(8, false)).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let flow_id = format!("refresh-{wb}");
    let (owner_of_flow,): (Option<Uuid>,) = sqlx::query_as(
        "SELECT created_by FROM workflow.flows WHERE workspace_id = $1 AND flow_id = $2",
    )
    .bind(ws)
    .bind(&flow_id)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(owner_of_flow, Some(f.owner));
    let versions: Vec<(Option<Uuid>,)> = sqlx::query_as(
        "SELECT v.created_by FROM workflow.flow_versions v JOIN workflow.flows fl ON fl.id = v.flow_id \
          WHERE fl.workspace_id = $1 AND fl.flow_id = $2 ORDER BY v.version",
    )
    .bind(ws)
    .bind(&flow_id)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    assert!(
        versions.len() >= 2,
        "the pause is a new version: {versions:?}"
    );
    assert!(
        versions.iter().all(|(by,)| *by == Some(f.owner)),
        "{versions:?}"
    );
}

/// F2 (S3-2): a run does not hold a pool connection while it validates, and a second run
/// during the first still gets `refresh_running`.
#[tokio::test]
async fn a_run_holds_no_connection_while_it_validates() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.engine.hold_count.lock().unwrap() = Some((entered.clone(), release.clone()));

    let first = f.run(wb, &f.editor_tok);
    let probe = async {
        entered.notified().await;
        let pool = &f.db.pool;
        // A connection handed back is idle a moment later: give it one.
        let mut busy = pool.size() as usize - pool.num_idle();
        for _ in 0..20 {
            if busy == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            busy = pool.size() as usize - pool.num_idle();
        }
        // The second run must not wait for the gate: take it off first.
        let second = tokio::time::timeout(Duration::from_secs(10), f.run(wb, &f.owner_tok)).await;
        release.notify_one();
        (busy, second)
    };
    let both = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(first, probe)
    });
    let ((s, v), (busy, second)) = both.await.expect("the run and the probe finished in 60 s");
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        busy, 0,
        "a run held {busy} pool connection(s) while validating"
    );
    let (s2, v2) = second.expect("the second run answered");
    assert_eq!(s2, StatusCode::CONFLICT, "{v2}");
    assert_eq!(v2["code"], json!("refresh_running"));
}

/// F3 (S4-3): the admin's pause reads the policy under a row lock, so it cannot overwrite a
/// schedule the owner changed in between.
#[tokio::test]
async fn a_pause_does_not_overwrite_a_schedule_changed_meanwhile() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.put_refresh(wb, &f.owner_tok, daily(8, true)).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // The owner's change is in flight: the row is locked and holds hour 9.
    let mut tx = f.db.pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE sheets.refresh_policies SET schedule = jsonb_set(schedule, '{hour}', '9') \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&mut *tx)
    .await
    .unwrap();
    let pause = f.put_refresh(wb, &f.admin_tok, daily(8, false));
    let commit = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        tx.commit().await.unwrap();
    };
    let ((_s, _v), ()) = tokio::join!(pause, commit);

    let (stored,): (Value,) =
        sqlx::query_as("SELECT schedule FROM sheets.refresh_policies WHERE workbook_id = $1")
            .bind(wb)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(
        stored["hour"],
        json!(9),
        "the owner's change was lost: {stored}"
    );
}

/// F4 (S4-4): a run on a workbook without a policy stores nothing, so it says so and writes no
/// audit event claiming it worked.
#[tokio::test]
async fn a_run_on_an_on_open_workbook_is_skipped_not_ok() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.drain_audit().await;
    f.engine.clear();
    let (s, v) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"], json!("skipped"), "{v}");
    assert!(sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).is_none());
    assert!(f.engine.log().is_empty(), "nothing to validate: no policy");
}

/// F5 (S4-5): the reason of a failed tab is for people who can write the workbook (spec §4.5).
#[tokio::test]
async fn a_reader_sees_that_a_tab_failed_but_not_why() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    *f.engine.fail_count.lock().unwrap() = Some(("orders".into(), Error::Forbidden));
    let (s, v) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"], json!("failed"), "{v}");

    for (tok, writer) in [(&f.viewer_tok, false), (&f.editor_tok, true)] {
        let (s, w) = f.call("GET", &format!("/{wb}"), tok, None).await;
        assert_eq!(s, StatusCode::OK, "{w}");
        let tab = &w["refresh_status"]["tabs"][0];
        assert_eq!(tab["key"], json!("t1"), "{w}");
        assert_eq!(tab["code"], v["tabs"][0]["code"]);
        assert_eq!(
            tab["message"].as_str().unwrap().is_empty(),
            !writer,
            "writer={writer}: {tab}"
        );
        let (s, p) = f.get_refresh(wb, tok).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        let tab = &p["status"]["tabs"][0];
        assert_eq!(
            tab["message"].as_str().unwrap().is_empty(),
            !writer,
            "writer={writer}: {tab}"
        );
    }
}
