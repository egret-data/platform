//! S4 B3: the refresh point (spec §4.3–§4.4). DB-gated; a fake engine moves the table's snapshot.

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn codes(v: &Value) -> Vec<String> {
    v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap().to_string())
        .collect()
}

async fn window_sql(f: &Fixture, wb: Uuid, tab: &str, tok: &str, session: &str) -> Vec<String> {
    f.engine.clear();
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/{tab}/window"),
            tok,
            Some(json!({ "offset": 0, "limit": 5, "session": session })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    f.engine.log().into_iter().map(|(_, s)| s).collect()
}

#[tokio::test]
async fn manual_mode_holds_viewers_at_the_point_until_someone_updates_it() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.engine.set_snapshot(Snap::Id(1));
    f.set_manual(wb).await; // owner takes the point at S1
    f.engine.set_snapshot(Snap::Id(2)); // new data lands: S2
    f.drain_audit().await;

    // A viewer opens: pinned to S1, "data as of" is the point's time, mode manual.
    f.engine.clear();
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(open["refresh_mode"], json!("manual"));
    assert_eq!(open["pinned"], json!(true));
    assert!(open["point_at"].is_string(), "{open}");
    assert_eq!(open["data_as_of"], open["point_at"]);
    assert!(codes(&open).is_empty(), "{open}");
    let ids = pinned_ids(&f.engine.sqls_as(f.viewer));
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 1), "{ids:?}");
    let sql = window_sql(
        &f,
        wb,
        "t1",
        &f.viewer_tok,
        open["session"].as_str().unwrap(),
    )
    .await;
    assert!(pinned_ids(&sql).iter().all(|i| *i == 1), "{sql:?}");

    // The viewer's own Refresh reads the latest (S2) for that session only (O7).
    f.engine.clear();
    let (s, own) = f.personal_refresh(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{own}");
    assert_eq!(own["point_at"], Value::Null, "{own}");
    assert_eq!(own["refresh_mode"], json!("manual"));
    let ids = pinned_ids(&f.engine.sqls_as(f.viewer));
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 2), "{ids:?}");

    // Another open: back at S1, because a personal Refresh never moves the point.
    f.engine.clear();
    let (s, again) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(again["point_at"], open["point_at"]);
    let ids = pinned_ids(&f.engine.sqls_as(f.viewer));
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 1), "{ids:?}");

    // An editor's "Update for everyone" moves the point to S2 and is audited.
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(status["state"], json!("ok"));
    assert_eq!(status["via"], json!("update"));
    let events = f.drain_audit().await;
    let d = sheet_mutation(&events, "sheet.refresh", wb).expect("sheet.refresh audit");
    assert_eq!(d["via"], json!("update"));
    assert_eq!(d["status"], json!("ok"));
    assert_eq!(d["tabs"], json!(1));
    assert_eq!(d["failed_tabs"], json!([]));
    f.engine.clear();
    let (_, after) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_ne!(after["point_at"], open["point_at"]);
    let ids = pinned_ids(&f.engine.sqls_as(f.viewer));
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 2), "{ids:?}");
}

#[tokio::test]
async fn the_owners_run_is_run_now() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(status["via"], json!("run_now"));
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).unwrap();
    assert_eq!(d["via"], json!("run_now"));
}

#[tokio::test]
async fn point_pins_snapshot_not_rows() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.engine.set_snapshot(Snap::Id(1));
    f.set_manual(wb).await; // the owner sees all rows and takes the point at S1
    f.engine.set_snapshot(Snap::Id(2));
    f.engine.clear();
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    let window = window_sql(
        &f,
        wb,
        "t1",
        &f.viewer_tok,
        open["session"].as_str().unwrap(),
    )
    .await;
    // Every data statement of the viewer's reads ran as the viewer, at S1; none ran as the owner.
    assert!(!window.is_empty());
    assert!(pinned_ids(&window).iter().all(|i| *i == 1), "{window:?}");
    assert!(f.engine.sqls_as(f.owner).is_empty());
    let all: Vec<_> = f
        .engine
        .log()
        .into_iter()
        .filter(|(p, _)| *p != SERVICE)
        .collect();
    assert!(all.iter().all(|(p, _)| *p == f.viewer), "{all:?}");
}

#[tokio::test]
async fn the_run_validates_as_the_caller_not_as_anyone_else() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    f.engine.clear();
    let (s, _) = f.run(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::OK);
    let log: Vec<_> = f
        .engine
        .log()
        .into_iter()
        .filter(|(p, _)| *p != SERVICE)
        .collect();
    assert!(log.iter().any(|(_, s)| s.contains("count(*)")), "{log:?}");
    assert!(log.iter().all(|(p, _)| *p == f.editor), "{log:?}");
}

#[tokio::test]
async fn a_point_without_the_tables_key_reads_latest_with_point_partial() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.engine.set_snapshot(Snap::Id(1));
    f.set_manual(wb).await;
    // A point from before this table was added: it holds no key for it.
    sqlx::query(
        "UPDATE sheets.refresh_policies SET point = jsonb_set(point, '{pins}', '{}') WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&f.db.pool)
    .await
    .unwrap();
    f.engine.set_snapshot(Snap::Id(2));
    f.engine.clear();
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(codes(&open), vec!["point_partial"]);
    let ids = pinned_ids(&f.engine.sqls_as(f.viewer));
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 2), "{ids:?}");
}

#[tokio::test]
async fn an_expired_snapshot_falls_back_to_latest_and_says_so() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.engine.set_snapshot(Snap::Id(1));
    f.set_manual(wb).await;
    f.engine.set_snapshot(Snap::Id(2));
    *f.engine.reject_snapshot.lock().unwrap() = Some(1); // expire_snapshots removed S1
    f.engine.clear();
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(codes(&open), vec!["point_expired"]);
    let msg = open["warnings"][0]["message"].as_str().unwrap();
    assert!(
        msg.starts_with("Data of iceberg.sales.orders from ")
            && msg.ends_with("is no longer kept. Showing the latest data."),
        "{msg}"
    );
    assert!(open["session"].is_string());
    assert_eq!(open["point_at"], Value::Null);
    let ids = pinned_ids(&f.engine.sqls_as(f.viewer));
    assert!(ids.contains(&2), "{ids:?}");
}

#[tokio::test]
async fn a_source_that_cannot_be_pinned_reads_live_with_live_source() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.engine.set_snapshot(Snap::NotIceberg);
    f.set_manual(wb).await;
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(codes(&open), vec!["live_source"]);
    assert_eq!(open["pinned"], json!(false));
    assert_eq!(open["refresh_mode"], json!("manual"));
}

#[tokio::test]
async fn on_open_workbooks_open_as_before() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, open) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(open["refresh_mode"], json!("on_open"));
    assert_eq!(open["point_at"], Value::Null);
    assert!(codes(&open).is_empty());
}

#[tokio::test]
async fn two_runs_at_once_one_is_skipped() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    f.drain_audit().await;
    // Another run holds the workbook's refresh lock.
    let mut tx = f.db.pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('sheets.refresh:' || $1::text))")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    let (s, v) = f.run(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], json!("refresh_running"));
    assert!(sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).is_none());
    tx.rollback().await.unwrap();
    let (s, _) = f.run(wb, &f.editor_tok).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_trashed_workbook_does_not_refresh() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    let (s, _) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    f.drain_audit().await;
    let (s, _) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).is_none());
}

#[tokio::test]
async fn a_reader_cannot_update_for_everyone() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(wb).await;
    let (s, _) = f.run(wb, &f.viewer_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
