//! S4 B9 — export jobs: the `sheet:export` check, creator-only job routes, the per-user limit,
//! the one-time download and its 1 h expiry, the sweeper, cancel, restart and timeout, sheet and
//! pivot tabs, selections (spec §6, §7, §10; plan §B9).
//! DB-gated on `egret_test`; a real `CedarPdp`, a fake streaming engine, an in-memory store.

mod export_common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::StatusCode;
use egret_core::TabularResult;
use egret_sheets::export::job;
use export_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn rows(n: usize) -> Vec<Vec<Value>> {
    (0..n)
        .map(|i| vec![json!(i + 1), json!("EU"), json!(format!("s{}", i + 1))])
        .collect()
}

const CSV: &str = r#"{ "format": "csv", "scope": "tab" }"#;

fn csv() -> Value {
    serde_json::from_str(CSV).unwrap()
}

/// Settle the object deletes the download spawns.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

// ── permission ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn without_sheet_export_the_start_is_403_with_no_job_and_no_audit() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    for tok in [&f.limited_tok, &f.viewer_tok] {
        let r = f.start(wb, "t1", tok, csv()).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json());
        assert_eq!(r.code(), "export_forbidden");
        assert!(
            r.json()["error"]
                .as_str()
                .unwrap()
                .starts_with("You can open this workbook but not download its data."),
            "{}",
            r.json()
        );
        // Checked before the workbook: an unknown id answers the same.
        let r = f.start(Uuid::new_v4(), "t1", tok, csv()).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.code(), "export_forbidden");
    }
    assert_eq!(f.job_rows().await, 0);
    assert!(f.exports_audited().await.is_empty());
    assert!(f.engine.calls().is_empty());
}

#[tokio::test]
async fn other_user_cannot_read_or_download_job() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(f.wait(wb, id, &f.a_tok).await["state"], "done");
    for tok in [&f.b_tok, &f.admin_tok, &f.owner_tok] {
        assert_eq!(f.job(wb, id, tok).await.status, StatusCode::NOT_FOUND);
        assert_eq!(f.file(wb, id, tok).await.status, StatusCode::NOT_FOUND);
        assert_eq!(f.cancel(wb, id, tok).await.status, StatusCode::NOT_FOUND);
    }
    // Nothing was spent: the creator still downloads the file.
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(csv_lines(&file.bytes).len(), 3);
}

#[tokio::test]
async fn cross_workspace_ids_are_404() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(1));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait(wb, id, &f.a_tok).await;
    let r = f
        .raw(
            "POST",
            &f.other_slug,
            &format!("/{wb}/tabs/t1/export"),
            &f.other_tok,
            &[],
            Some(csv()),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json());
    for (m, p) in [
        ("GET", format!("/{wb}/exports/{id}")),
        ("GET", format!("/{wb}/exports/{id}/file")),
        ("DELETE", format!("/{wb}/exports/{id}")),
    ] {
        let r = f.raw(m, &f.other_slug, &p, &f.other_tok, &[], None).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {p}");
    }
    // The job under another workbook id of the same workspace is not found either.
    let other_wb = f.workbook("Other", vec![f.data_tab("t1", "Orders")]).await;
    assert_eq!(
        f.job(other_wb, id, &f.a_tok).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(f.file(wb, id, &f.a_tok).await.status, StatusCode::OK);
}

#[tokio::test]
async fn without_an_object_store_the_start_is_503() {
    let f = fixture_with(Opts {
        no_store: true,
        ..Opts::default()
    })
    .await;
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let r = f.start(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.code(), "export_unavailable");
    assert_eq!(f.job_rows().await, 0);
}

// ── limits and the one-time download ────────────────────────────────────────

#[tokio::test]
async fn a_third_running_export_is_429_and_an_unfinished_one_is_409() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2000));
    f.engine.set_rows(f.b, rows(2000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let one = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let _two = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let r = f.start(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json());
    assert_eq!(r.code(), "too_many_exports");
    assert_eq!(
        r.json()["error"],
        "You already have 2 downloads in progress. Wait for one to finish."
    );
    // The limit is per user.
    f.start_ok(wb, "t1", &f.b_tok, csv()).await;
    let r = f.file(wb, one, &f.a_tok).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.code(), "export_not_ready");
    // A cancelled one frees its place.
    assert_eq!(
        f.cancel(wb, one, &f.a_tok).await.status,
        StatusCode::NO_CONTENT
    );
    f.start_ok(wb, "t1", &f.a_tok, csv()).await;
}

#[tokio::test]
async fn the_second_download_is_410_export_gone() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(f.wait(wb, id, &f.a_tok).await["state"], "done");
    assert_eq!(f.store.keys().len(), 1);
    assert_eq!(f.file(wb, id, &f.a_tok).await.status, StatusCode::OK);
    let r = f.file(wb, id, &f.a_tok).await;
    assert_eq!(r.status, StatusCode::GONE);
    assert_eq!(r.code(), "export_gone");
    assert_eq!(
        r.json()["error"],
        "This download has expired or was already used. Export again."
    );
    settle().await;
    assert!(f.store.keys().is_empty(), "downloaded file deleted");
    assert_eq!(f.job(wb, id, &f.a_tok).await.json()["state"], "expired");
}

#[tokio::test]
async fn two_downloads_at_once_send_the_file_once() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait(wb, id, &f.a_tok).await;
    let (x, y) = tokio::join!(f.file(wb, id, &f.a_tok), f.file(wb, id, &f.a_tok));
    let mut got = [x.status, y.status];
    got.sort();
    assert_eq!(got, [StatusCode::OK, StatusCode::GONE]);
}

#[tokio::test]
async fn a_download_after_an_hour_is_410_and_the_sweeper_deletes_the_file() {
    let f = fixture_fresh().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let done = f.wait(wb, id, &f.a_tok).await;
    let created: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(done["created_at"].clone()).unwrap();
    let expires: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(done["expires_at"].clone()).unwrap();
    assert_eq!((expires - created).num_seconds(), 3600);
    f.clock.store(3601, Ordering::SeqCst);
    let r = f.file(wb, id, &f.a_tok).await;
    assert_eq!(r.status, StatusCode::GONE);
    assert_eq!(r.code(), "export_gone");
    assert_eq!(
        f.store.keys().len(),
        1,
        "the sweeper deletes it, not the refused read"
    );
    // Sweep with the real clock and only this job past its time: the test database is shared.
    f.clock.store(0, Ordering::SeqCst);
    sqlx::query(
        "UPDATE sheets.export_jobs SET expires_at = now() - interval '1 second' WHERE id = $1",
    )
    .bind(id)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let swept = egret_sheets::export::sweep::sweep_expired(&f.db, &f.st.sheets.exports)
        .await
        .unwrap();
    assert!(swept >= 1);
    assert!(f.store.keys().is_empty());
    assert_eq!(f.job(wb, id, &f.a_tok).await.json()["state"], "expired");
}

#[tokio::test]
async fn the_sweeper_keeps_a_file_still_in_its_hour() {
    let f = fixture_fresh().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait(wb, id, &f.a_tok).await;
    egret_sheets::export::sweep::sweep_expired(&f.db, &f.st.sheets.exports)
        .await
        .unwrap();
    assert_eq!(f.store.keys().len(), 1);
    assert_eq!(f.file(wb, id, &f.a_tok).await.status, StatusCode::OK);
}

/// A finished job straight from the store, without the route's 410 check in front.
async fn done_job(f: &Fixture) -> Uuid {
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(f.wait(wb, id, &f.a_tok).await["state"], "done");
    id
}

#[tokio::test]
async fn two_claims_at_once_on_one_done_job_give_the_file_to_exactly_one() {
    // QA S4 on B9 (M3/M5/M10): the store's guards, not the route's 410, decide the race.
    for _ in 0..10 {
        let f = fixture().await;
        let id = done_job(&f).await;
        let now = f.st.sheets.exports.now();
        let (a, b) = tokio::join!(
            job::claim_download(&f.db, id, now),
            job::claim_download(&f.db, id, now)
        );
        let got: Vec<String> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
        assert_eq!(got.len(), 1, "{got:?}");
        let row = job::get(&f.db, id).await.unwrap().unwrap();
        assert_eq!(row.state, "expired");
        assert!(row.object_key.is_none());
        assert_eq!(job::claim_download(&f.db, id, now).await.unwrap(), None);
    }
}

#[tokio::test]
async fn a_claim_on_a_job_that_is_not_done_gets_nothing_even_with_a_key() {
    let f = fixture().await;
    let id = done_job(&f).await;
    let now = f.st.sheets.exports.now();
    for state in ["queued", "running", "failed", "cancelled", "expired"] {
        sqlx::query("UPDATE sheets.export_jobs SET state = $2 WHERE id = $1")
            .bind(id)
            .bind(state)
            .execute(&f.db.pool)
            .await
            .unwrap();
        assert_eq!(
            job::claim_download(&f.db, id, now).await.unwrap(),
            None,
            "{state}"
        );
    }
    let row = job::get(&f.db, id).await.unwrap().unwrap();
    assert!(row.object_key.is_some(), "a refused claim keeps the key");
}

#[tokio::test]
async fn a_claim_on_a_done_job_without_a_key_gets_nothing() {
    let f = fixture().await;
    let id = done_job(&f).await;
    sqlx::query("UPDATE sheets.export_jobs SET object_key = NULL WHERE id = $1")
        .bind(id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let now = f.st.sheets.exports.now();
    assert_eq!(job::claim_download(&f.db, id, now).await.unwrap(), None);
    let row = job::get(&f.db, id).await.unwrap().unwrap();
    assert_eq!(row.state, "done", "nothing was claimed");
}

// ── sessions and scope ──────────────────────────────────────────────────────

#[tokio::test]
async fn a_session_of_another_tab_is_session_expired() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f
        .workbook(
            "Sales",
            vec![f.data_tab("t1", "Orders"), f.data_tab("t2", "Returns")],
        )
        .await;
    let s2 = f.open(wb, "t2", &f.a_tok).await;
    let r = f
        .start(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": s2 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::GONE, "{}", r.json());
    assert_eq!(r.code(), "session_expired");
    // Another viewer's session of the right tab is refused too.
    let s1 = f.open(wb, "t1", &f.b_tok).await;
    let r = f
        .start(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": s1 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json());
    assert_eq!(f.job_rows().await, 0);
    // The viewer's own session reads at its pins.
    let mine = f.open(wb, "t1", &f.a_tok).await;
    let id = f
        .start_ok(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": mine }),
        )
        .await;
    assert_eq!(f.wait(wb, id, &f.a_tok).await["state"], "done");
    let sql = f.engine.calls().last().unwrap().sql.clone();
    assert!(sql.contains("FOR VERSION AS OF 7"), "{sql}");
}

#[tokio::test]
async fn a_selection_on_a_pivot_tab_is_400() {
    let f = fixture().await;
    let wb = f
        .workbook(
            "Sales",
            vec![f.data_tab("t1", "Orders"), Fixture::pivot_tab("p1", "t1")],
        )
        .await;
    let r = f
        .start(
            wb,
            "p1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "selection",
                    "selection": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.json());
    assert_eq!(r.code(), "invalid_input");
    // A selection scope without a range is refused as well.
    let r = f
        .start(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "selection" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(f.job_rows().await, 0);
}

#[tokio::test]
async fn selection_rows_past_the_end_are_clipped_and_columns_follow_the_view() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(3));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f
        .start_ok(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "selection",
                    "selection": { "r0": 1, "c0": 1, "r1": 100, "c1": 50 } }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["rows_written"], 2, "{done}");
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(csv_lines(&file.bytes), ["region,Secret", "EU,s2", "EU,s3"]);
    let audited = f.exports_audited().await;
    assert_eq!(audited[0]["scope"], "selection");
    assert_eq!(audited[0]["columns"], 2);
    // A first column past the view is outside the tab.
    let r = f
        .start(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "selection",
                    "selection": { "r0": 0, "c0": 3, "r1": 0, "c1": 4 } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn hidden_columns_are_left_out_and_order_is_kept() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(1));
    let mut tab = f.data_tab("t1", "Orders");
    tab["columns"] = json!([
        { "id": "region", "label": null, "hidden": true, "width": 80, "format": { "kind": "general" } },
        { "id": "secret", "label": "Secret", "hidden": false, "width": 80, "format": { "kind": "general" } }
    ]);
    tab["order"] = json!(["secret", "id", "region"]);
    let wb = f.workbook("Sales", vec![tab]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait(wb, id, &f.a_tok).await;
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(csv_lines(&file.bytes), ["Secret,id", "s1,1"]);
}

// ── sheet and pivot tabs ────────────────────────────────────────────────────

#[tokio::test]
async fn a_sheet_tab_exports_its_evaluated_values_for_the_used_range() {
    let f = fixture().await;
    let wb = f
        .workbook(
            "Plan",
            vec![
                f.data_tab("t1", "Orders"),
                Fixture::sheet_tab("s1", "Budget"),
            ],
        )
        .await;
    f.ops(
        wb,
        "s1",
        json!([{ "op": "set_range", "r": 0, "c": 0,
                 "inputs": [["1", "2"], ["=A1+B1", "x"], ["", "=1/0"]] }]),
    )
    .await;
    let id = f.start_ok(wb, "s1", &f.a_tok, csv()).await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["file_name"], "Plan - Budget.csv");
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(csv_lines(&file.bytes), ["A,B", "1,2", "3,x", ",#DIV/0!"]);
    // A selection reads exactly its range.
    let id = f
        .start_ok(
            wb,
            "s1",
            &f.a_tok,
            json!({ "format": "xlsx", "scope": "selection",
                    "selection": { "r0": 1, "c0": 0, "r1": 1, "c1": 2 } }),
        )
        .await;
    f.wait(wb, id, &f.a_tok).await;
    let sheet = xlsx_rows(&f.file(wb, id, &f.a_tok).await.bytes);
    // G7b: the cells of row 2 at their own addresses, without a row of column letters.
    assert_eq!(sheet, [vec!["3", "x"]]);
    let audited = f.exports_audited().await;
    assert_eq!(audited[0]["kind"], "sheet");
    assert_eq!(audited[0]["rows"], 3);
}

/// G7a × S4: cell formats (number format, font, fill, borders, a merge) never change what a
/// sheet tab exports. The file holds the evaluated values, not the formatted text, and a cell
/// that only carries a format does not widen a CSV. What an XLSX keeps of the formats is in
/// `g7b_export_formats.rs`.
#[tokio::test]
async fn a_formatted_sheet_tab_exports_its_values_unchanged() {
    let f = fixture().await;
    let wb = f
        .workbook("Plan", vec![Fixture::sheet_tab("s1", "Budget")])
        .await;
    f.ops(
        wb,
        "s1",
        json!([
            { "op": "set_range", "r": 0, "c": 0, "inputs": [["1234.5", "x"], ["=A1*2", ""]] },
            { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
              "style": { "num_fmt": "#,##0.00", "b": true, "i": true, "fill": "#FDE68A",
                         "color": "#1D4ED8", "h": "right", "size": 14 } },
            { "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
              "preset": "all", "side": { "style": "thin", "color": "#000000" } },
            { "op": "merge", "range": { "r0": 1, "c0": 0, "r1": 1, "c1": 1 }, "mode": "all" },
            // Formatted but empty: outside the used range.
            { "op": "format", "range": { "r0": 4, "c0": 3, "r1": 6, "c1": 5 },
              "style": { "fill": "#FDE68A" } }
        ]),
    )
    .await;
    let id = f.start_ok(wb, "s1", &f.a_tok, csv()).await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["rows_written"], 2, "{done}");
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(csv_lines(&file.bytes), ["A,B", "1234.5,x", "2469,"]);
    let id = f
        .start_ok(
            wb,
            "s1",
            &f.a_tok,
            json!({ "format": "xlsx", "scope": "tab" }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    let sheet = xlsx_rows(&f.file(wb, id, &f.a_tok).await.bytes);
    // G7b: every cell at its own address; the format-only cells D5:F7 are in the file too.
    assert_eq!(
        sheet[..2],
        [["1234.5", "x"], ["2469", ""]].map(|r| {
            let mut r: Vec<String> = r.iter().map(|s| s.to_string()).collect();
            r.resize(sheet[0].len(), String::new());
            r
        })
    );
    assert!(
        sheet[2..].iter().flatten().all(String::is_empty),
        "{sheet:?}"
    );
}

#[tokio::test]
async fn a_pivot_exports_its_flat_result_with_totals_labelled() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(3));
    *f.engine.viz.lock().unwrap() = Some(TabularResult {
        columns: vec![
            col("region", "varchar"),
            col("sum:id", "bigint"),
            col("__grp_0", "integer"),
        ],
        rows: vec![
            vec![json!("EU"), json!(3), json!(0)],
            vec![json!("US"), json!(2), json!(0)],
            vec![json!(null), json!(5), json!(1)],
        ],
        row_count: 3,
        ..Default::default()
    });
    let wb = f
        .workbook(
            "Sales",
            vec![f.data_tab("t1", "Orders"), Fixture::pivot_tab("p1", "t1")],
        )
        .await;
    let session = f.open(wb, "t1", &f.a_tok).await;
    let id = f
        .start_ok(
            wb,
            "p1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": session }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(
        csv_lines(&file.bytes),
        ["region,sum:id", "EU,3", "US,2", "Total,5"]
    );
    let audited = f.exports_audited().await;
    assert_eq!(audited[0]["kind"], "pivot");
    // The app sends no session for a pivot or chart tab: the same file, not a 400.
    let id = f.start_ok(wb, "p1", &f.a_tok, csv()).await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(f.file(wb, id, &f.a_tok).await.bytes, file.bytes);
}

// ── cancel, restart, timeout, engine errors ─────────────────────────────────

#[tokio::test]
async fn cancel_mid_stream_drops_the_stream_and_leaves_no_file() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(1000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait_for(id, |v| v["state"] == "running").await;
    for _ in 0..200 {
        if f.engine.started.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        f.cancel(wb, id, &f.a_tok).await.status,
        StatusCode::NO_CONTENT
    );
    let v = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(v["state"], "cancelled");
    for _ in 0..200 {
        if f.engine.dropped_early.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        f.engine.dropped_early.load(Ordering::SeqCst),
        1,
        "stream dropped"
    );
    // The cancel route answers before the job has removed its partial file, so wait for that.
    let mut left = Vec::new();
    for _ in 0..200 {
        left = std::fs::read_dir(&f.st.sheets.exports.temp_dir)
            .unwrap()
            .collect();
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(left.is_empty(), "partial file deleted: {left:?}");
    assert!(f.store.keys().is_empty());
    assert!(f.exports_audited().await.is_empty());
    assert_eq!(f.file(wb, id, &f.a_tok).await.status, StatusCode::GONE);
}

#[tokio::test]
async fn deleting_a_finished_job_deletes_its_file() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait(wb, id, &f.a_tok).await;
    assert_eq!(
        f.cancel(wb, id, &f.a_tok).await.status,
        StatusCode::NO_CONTENT
    );
    assert!(f.store.keys().is_empty());
    assert_eq!(f.file(wb, id, &f.a_tok).await.status, StatusCode::GONE);
}

/// Move job `id`'s `created_at` back by `secs` seconds (the database is shared: no clock jump).
async fn age(f: &Fixture, id: Uuid, secs: i64) {
    sqlx::query(
        "UPDATE sheets.export_jobs SET created_at = now() - make_interval(secs => $2) \
          WHERE id = $1",
    )
    .bind(id)
    .bind(secs as f64)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_sweeper_fails_jobs_older_than_the_timeout_and_grace_and_frees_the_limit() {
    // QA S4 on B9: an instance that crashed (or a rolling deploy) leaves jobs `running` that
    // count toward the per-user limit; only age past timeout + grace marks them lost.
    let f = fixture_fresh().await;
    f.engine.set_rows(f.a, rows(1000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let lost = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let young = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.wait_for(lost, |v| v["state"] == "running").await;
    f.wait_for(young, |v| v["state"] == "running").await;
    let r = f.start(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json());

    let limit =
        (f.st.sheets.exports.timeout + egret_sheets::export::sweep::STALE_GRACE).as_secs() as i64;
    age(&f, lost, limit + 5).await;
    age(&f, young, limit - 30).await;
    let n = egret_sheets::export::sweep::fail_stale(&f.db, &f.st.sheets.exports)
        .await
        .unwrap();
    assert!(n >= 1);
    let v = f.job(wb, lost, &f.a_tok).await.json();
    assert_eq!(v["state"], "failed", "{v}");
    assert_eq!(v["error"]["code"], "export_interrupted");
    assert_eq!(v["error"]["message"], job::RESTART_MESSAGE);
    let v = f.job(wb, young, &f.a_tok).await.json();
    assert_eq!(
        v["state"], "running",
        "a job inside its time is never cut: {v}"
    );

    // The lost job no longer counts toward the two-per-user limit.
    let third = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.cancel(wb, young, &f.a_tok).await;
    f.cancel(wb, third, &f.a_tok).await;
}

#[tokio::test]
async fn the_sweeper_fails_a_lost_queued_job_and_keeps_finished_ones() {
    let f = fixture_fresh().await;
    let done = done_job(&f).await;
    let wb = job::get(&f.db, done).await.unwrap().unwrap().workbook_id;
    f.engine.set_rows(f.b, rows(1000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    let queued = f.start_ok(wb, "t1", &f.b_tok, csv()).await;
    f.wait_for(queued, |v| v["state"] == "running").await;
    sqlx::query("UPDATE sheets.export_jobs SET state = 'queued' WHERE id = $1")
        .bind(queued)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let limit =
        (f.st.sheets.exports.timeout + egret_sheets::export::sweep::STALE_GRACE).as_secs() as i64;
    age(&f, queued, limit + 5).await;
    age(&f, done, limit + 5).await;
    egret_sheets::export::sweep::fail_stale(&f.db, &f.st.sheets.exports)
        .await
        .unwrap();
    assert_eq!(
        job::get(&f.db, queued).await.unwrap().unwrap().state,
        "failed"
    );
    let row = job::get(&f.db, done).await.unwrap().unwrap();
    assert_eq!(
        row.state, "done",
        "a finished job is the expiry sweep's, not this one's"
    );
    assert!(row.object_key.is_some());
}

#[tokio::test]
async fn a_job_past_its_time_fails_with_export_timeout() {
    let f = fixture_with(Opts {
        timeout: Duration::from_millis(300),
        ..Opts::default()
    })
    .await;
    f.engine.set_rows(f.a, rows(1000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let v = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(v["state"], "failed", "{v}");
    assert_eq!(v["error"]["code"], "export_timeout");
    assert_eq!(v["error"]["message"], job::TIMEOUT_MESSAGE);
    assert_eq!(f.engine.dropped_early.load(Ordering::SeqCst), 1);
    assert!(f.store.keys().is_empty());
}

#[tokio::test]
async fn a_stalled_upload_fails_with_export_timeout_within_the_timeout() {
    let timeout = Duration::from_millis(300);
    let f = fixture_with(Opts {
        timeout,
        stall_upload: true,
        ..Opts::default()
    })
    .await;
    f.engine.set_rows(f.a, rows(3));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let started = std::time::Instant::now();
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let v = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(v["state"], "failed", "{v}");
    assert_eq!(v["error"]["code"], "export_timeout");
    assert_eq!(v["error"]["message"], job::TIMEOUT_MESSAGE);
    // The job ends itself, long before the sweeper's timeout + grace (300 s); a loaded runner can
    // add seconds to the poll, so leave headroom over the 300 ms job timeout.
    assert!(
        started.elapsed() < timeout + Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(f.store.keys().is_empty());
    assert!(f.exports_audited().await.is_empty());
}

#[tokio::test]
async fn an_engine_error_fails_the_job_without_the_engines_words() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(1000));
    f.engine.batch.store(100, Ordering::SeqCst);
    *f.engine.fail_with.lock().unwrap() = Some("Table iceberg.secret_schema.t: boom".into());
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let v = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(v["state"], "failed", "{v}");
    assert!(!v.to_string().contains("secret_schema"), "{v}");
    assert!(f.store.keys().is_empty());
    assert!(f.exports_audited().await.is_empty());
}

// ── edge cases ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn without_a_streaming_engine_the_port_default_caps_at_100k() {
    let f = fixture_with(Opts {
        plain: true,
        ..Opts::default()
    })
    .await;
    f.engine.set_rows(f.a, rows(100_001));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let mut v = Value::Null;
    for _ in 0..3000 {
        v = f.job(wb, id, &f.a_tok).await.json();
        if v["state"] != "queued" && v["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(v["state"], "done", "{v}");
    assert_eq!(
        v["rows_written"],
        egret_query_api::port::STREAM_DEFAULT_MAX_ROWS
    );
    assert_eq!(v["truncated"], true);
}

#[tokio::test]
async fn a_workbook_trashed_during_the_job_still_downloads_for_its_hour() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(500));
    f.engine.batch.store(50, Ordering::SeqCst);
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let r = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert!(r.status.is_success(), "{}", r.json());
    let v = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(v["state"], "done", "{v}");
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(csv_lines(&file.bytes).len(), 501);
    assert_eq!(f.exports_audited().await.len(), 1);
    // A new export of a trashed workbook is refused.
    assert_eq!(
        f.start(wb, "t1", &f.a_tok, csv()).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_export_reads_the_window_relation_as_the_viewer_with_bound_filters() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let mut tab = f.data_tab("t1", "Orders");
    tab["filters"] = json!([{ "column": "region", "op": "eq", "values": ["EU"] }]);
    tab["sort"] = json!([{ "column": "id", "dir": "desc" }]);
    let wb = f.workbook("Sales", vec![tab]).await;
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(f.wait(wb, id, &f.a_tok).await["state"], "done");
    let call = f.engine.calls().last().unwrap().clone();
    assert_eq!(call.viewer, f.a);
    assert!(call.sql.contains("WHERE"), "{}", call.sql);
    assert!(call.sql.contains("ORDER BY"), "{}", call.sql);
    assert!(!call.sql.contains("'EU'"), "values are bound: {}", call.sql);
    assert_eq!(call.sql.matches('?').count(), call.params.len());
    assert!(!call.params.is_empty());
}

// ── the slot is claimed before anything is planned (security review E2) ─────

#[tokio::test]
async fn a_third_start_is_429_before_any_planning_or_query() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    *f.engine.viz.lock().unwrap() = Some(TabularResult {
        columns: vec![col("region", "varchar"), col("sum:id", "bigint")],
        rows: vec![vec![json!("EU"), json!(3)]],
        row_count: 1,
        ..Default::default()
    });
    let wb = f
        .workbook(
            "Sales",
            vec![f.data_tab("t1", "Orders"), Fixture::pivot_tab("p1", "t1")],
        )
        .await;
    f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    let session = f.open(wb, "t1", &f.a_tok).await;
    // Both running jobs have asked the engine before the calls are counted.
    for _ in 0..500 {
        if f.engine.calls().len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(f.engine.calls().len(), 2);
    let (executed, streamed) = (
        f.engine.executes.lock().unwrap().len(),
        f.engine.calls().len(),
    );
    // A pivot start would run its query; a data start would plan and stream. Neither happens.
    let r = f
        .start(
            wb,
            "p1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": session }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json());
    assert_eq!(r.code(), "too_many_exports");
    assert_eq!(f.engine.executes.lock().unwrap().len(), executed);
    let r = f.start(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.json());
    assert_eq!(f.engine.calls().len(), streamed);
    assert_eq!(f.job_rows().await, 2);
}

#[tokio::test]
async fn a_plan_that_fails_frees_its_slot_and_leaves_no_job() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2000));
    f.engine.batch.store(100, Ordering::SeqCst);
    f.engine.stall.store(true, Ordering::SeqCst);
    let wb = f
        .workbook(
            "Sales",
            vec![f.data_tab("t1", "Orders"), f.data_tab("t2", "Returns")],
        )
        .await;
    f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    // A session of another tab fails the plan; three in a row would fill the limit if each kept
    // its slot.
    let s2 = f.open(wb, "t2", &f.a_tok).await;
    for _ in 0..3 {
        let r = f
            .start(
                wb,
                "t1",
                &f.a_tok,
                json!({ "format": "csv", "scope": "tab", "session": s2 }),
            )
            .await;
        assert_eq!(r.status, StatusCode::GONE, "{}", r.json());
    }
    assert_eq!(f.job_rows().await, 1, "a failed plan left a job behind");
    f.start_ok(wb, "t1", &f.a_tok, csv()).await;
}

#[tokio::test]
async fn a_sheet_export_keeps_blank_rows_and_columns_inside_the_used_range() {
    let f = fixture().await;
    let wb = f
        .workbook("Plan", vec![Fixture::sheet_tab("s1", "Gaps")])
        .await;
    f.ops(
        wb,
        "s1",
        json!([
            { "op": "set_range", "r": 0, "c": 0, "inputs": [["a"]] },
            { "op": "set_range", "r": 3, "c": 2, "inputs": [["z"]] },
        ]),
    )
    .await;
    let id = f.start_ok(wb, "s1", &f.a_tok, csv()).await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["rows_written"], 4, "{done}");
    assert_eq!(
        csv_lines(&f.file(wb, id, &f.a_tok).await.bytes),
        ["A,B,C", "a,,", ",,", ",,", ",,z"]
    );
    // A selection wider and taller than the filled cells is exact too, and the row limit cuts it.
    f.set_export_max_rows(2).await;
    let id = f
        .start_ok(
            wb,
            "s1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "selection",
                    "selection": { "r0": 0, "c0": 1, "r1": 5, "c1": 2 } }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["truncated"], true, "{done}");
    assert_eq!(
        csv_lines(&f.file(wb, id, &f.a_tok).await.bytes),
        ["B,C", ",", ","]
    );
}

// ── a start that never finishes planning ────────────────────────────────────

/// Start a pivot export whose engine query never answers, and give up on it after 200 ms:
/// the client went away, so the handler future is dropped while it plans.
async fn abandoned_pivot_start(f: &Fixture, wb: Uuid, session: &str) {
    let gone = tokio::time::timeout(
        Duration::from_millis(200),
        f.start(
            wb,
            "p1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": session }),
        ),
    )
    .await;
    assert!(gone.is_err(), "the planning query should still be waiting");
}

#[tokio::test]
async fn a_start_dropped_while_planning_gives_its_slot_back() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(3));
    f.engine.block_viz.store(true, Ordering::SeqCst);
    let wb = f
        .workbook(
            "Sales",
            vec![f.data_tab("t1", "Orders"), Fixture::pivot_tab("p1", "t1")],
        )
        .await;
    let session = f.open(wb, "t1", &f.a_tok).await;
    // Two abandoned starts: without the release they hold both of the user's slots.
    abandoned_pivot_start(&f, wb, &session).await;
    abandoned_pivot_start(&f, wb, &session).await;
    for _ in 0..500 {
        if f.job_rows().await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        f.job_rows().await,
        0,
        "an abandoned start left a queued row"
    );
    // A new start is accepted, not 429.
    f.engine.block_viz.store(false, Ordering::SeqCst);
    *f.engine.viz.lock().unwrap() = Some(TabularResult {
        columns: vec![col("region", "varchar"), col("sum:id", "bigint")],
        rows: vec![vec![json!("EU"), json!(3)]],
        row_count: 1,
        ..Default::default()
    });
    let id = f
        .start_ok(
            wb,
            "p1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab", "session": session }),
        )
        .await;
    // A start that did spawn its job is not discarded by the release.
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(f.job_rows().await, 1);
}

/// S5 B2: export is not a guarded write; it works while someone else holds the edit lease.
#[tokio::test]
async fn export_works_while_someone_else_holds_the_edit_lease() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(2));
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    let r = f
        .raw(
            "POST",
            &f.slug,
            &format!("/{wb}/edit/start"),
            &f.b_tok,
            &[],
            Some(json!({ "client": Uuid::new_v4() })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    let id = f.start_ok(wb, "t1", &f.a_tok, csv()).await;
    assert_eq!(f.wait(wb, id, &f.a_tok).await["state"], "done");
}
