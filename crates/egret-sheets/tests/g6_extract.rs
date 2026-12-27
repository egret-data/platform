//! G6 T5: Extract and Explode through the real routes (plan
//! 2026-12-25-r5-sheets-g6-extract-functions-plan.md). DB-gated on `egret_test`.

mod g6_common;

use std::sync::{Arc, Mutex};

use g6_common::*;
use serde_json::{json, Value};
use tokio::sync::Notify;

// ── permissions ─────────────────────────────────────────────────────────────

/// The preview and the write are both refused, and nothing changed: rev, document (which holds
/// the content hashes) and audit rows. The engine is never asked for rows.
async fn refused(f: &F, c: &Case, session: &Value, tok: &str, status: u16, code: &str) {
    let before = f.state(c.wb).await;
    f.audited().await;
    let reads = f.engine.reads().len();
    f.preview(c, session, tok).await.is(status, code);
    let op = c.op(session, "a review", &[], &[]);
    f.ops(c.wb, c.tab, tok, json!([op])).await.is(status, code);
    assert_eq!(f.state(c.wb).await, before);
    assert_eq!(f.audited().await, vec![]);
    assert_eq!(f.engine.reads().len(), reads, "no row was read");
}

#[tokio::test]
async fn extract_needs_export_right() {
    let f = fixture().await;
    let c = f.orders().await;
    // The writer may edit this workbook and open the table.
    let edit = json!([{ "op": "set", "r": 9, "c": 9, "input": "x" }]);
    f.ops(c.wb, "s1", &f.writer_tok, edit).await.ok();
    let session = f.session(&c, &f.writer_tok).await;
    refused(&f, &c, &session, &f.writer_tok, 403, "extract_forbidden").await;
    refused(
        &f,
        &c.clone().explode(),
        &session,
        &f.writer_tok,
        403,
        "extract_forbidden",
    )
    .await;
    let r = f.preview(&c, &session, &f.writer_tok).await;
    assert_eq!(
        r.body["error"],
        "You can edit this workbook but not copy its data into cells. Ask a workspace admin for \
         export access."
    );
}

#[tokio::test]
async fn extract_respects_the_paste_block() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    f.setting("paste_from_data", json!("block")).await;
    refused(&f, &c, &session, &f.a_tok, 403, "extract_blocked").await;
    refused(
        &f,
        &c.clone().explode(),
        &session,
        &f.a_tok,
        403,
        "extract_blocked",
    )
    .await;
    f.setting("paste_from_data", json!("allow")).await;
    f.extract_in(&c, &session, &f.a_tok).await.ok();
}

#[tokio::test]
async fn view_only_user_cannot_extract() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.viewer_tok).await;
    for c in [c.clone(), c.explode()] {
        let before = f.state(c.wb).await;
        f.audited().await;
        assert_eq!(f.preview(&c, &session, &f.viewer_tok).await.status, 403);
        let op = c.op(&session, "a review", &[], &[]);
        let r = f.ops(c.wb, "s1", &f.viewer_tok, json!([op])).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert_eq!(f.state(c.wb).await, before);
        assert_eq!(f.audited().await, vec![]);
        assert!(f.engine.reads().is_empty());
    }
}

/// Read and export rights are not enough: a preview tells as much as the write, so it asks for the
/// right to edit too.
#[tokio::test]
async fn a_preview_needs_the_right_to_edit() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.exporter_tok).await;
    let calls = f.engine.calls();
    for c in [c.clone(), c.explode()] {
        let r = f.preview(&c, &session, &f.exporter_tok).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert_ne!(r.code(), "extract_forbidden", "refused for the edit right");
    }
    assert_eq!(f.engine.calls(), calls, "the source was not touched");
}

#[tokio::test]
async fn source_revoked_after_open_is_refused() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    f.engine.forbidden.lock().unwrap().insert(f.a);
    refused(&f, &c, &session, &f.a_tok, 403, "source_forbidden").await;
    // A preview from before is no way in.
    let before = f.state(c.wb).await;
    let op = f.accepted(&c, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(403, "source_forbidden");
    assert_eq!(f.state(c.wb).await, before);
    // The other person still can.
    f.extract(&c, &f.b_tok).await.ok();
}

#[tokio::test]
async fn other_users_session_is_refused() {
    let f = fixture().await;
    let c = f.orders().await;
    let theirs = f.session(&c, &f.b_tok).await;
    refused(&f, &c, &theirs, &f.a_tok, 403, "session_forbidden").await;
}

#[tokio::test]
async fn another_persons_review_is_not_accepted() {
    let f = fixture().await;
    let c = f.orders().await;
    let (a, b) = (f.session(&c, &f.a_tok).await, f.session(&c, &f.b_tok).await);
    let theirs = f.preview(&c, &b, &f.b_tok).await.ok();
    let before = f.state(c.wb).await;
    let op = f.accepted(&c, &a, &theirs);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    assert_eq!(f.state(c.wb).await, before);
}

#[tokio::test]
async fn preview_runs_the_same_checks() {
    let f = fixture().await;
    let c = f.orders().await;
    // Expired, another table's, not a token, and a table that is not there.
    let old = f.old_session(&c, f.a, 9).await;
    refused(&f, &c, &old, &f.a_tok, 410, "session_expired").await;
    let other = f.case(vec![f.table("orders", "Orders")]).await;
    let foreign = f.session(&other, &f.a_tok).await;
    refused(&f, &c, &foreign, &f.a_tok, 400, "invalid_session").await;
    refused(&f, &c, &json!("nope"), &f.a_tok, 400, "invalid_session").await;
    let mine = f.session(&c, &f.a_tok).await;
    // Each check is asked before the next: who may not export hears nothing of the source.
    f.engine.forbidden.lock().unwrap().insert(f.a);
    f.setting("paste_from_data", json!("block")).await;
    let calls = f.engine.calls();
    refused(&f, &c, &mine, &f.a_tok, 403, "extract_blocked").await;
    assert_eq!(f.engine.calls(), calls, "the source was not touched");
    // A preview writes nothing and is not audited.
    f.engine.forbidden.lock().unwrap().clear();
    f.setting("paste_from_data", json!("allow")).await;
    let before = f.state(c.wb).await;
    f.audited().await;
    f.preview(&c, &mine, &f.a_tok).await.ok();
    assert_eq!(f.state(c.wb).await, before);
    assert_eq!(f.audited().await, vec![]);
    assert!(f.engine.reads().is_empty(), "a preview only counts rows");
}

// ── what was reviewed, and what changed since ───────────────────────────────

/// Preview, let `change` happen, then write what was accepted: refused, nothing written.
async fn changed_since<T>(f: &F, c: &Case, change: impl std::future::Future<Output = T>) {
    let session = f.session(c, &f.a_tok).await;
    let p = f.preview(c, &session, &f.a_tok).await.ok();
    change.await;
    let before = f.state(c.wb).await;
    f.audited().await;
    let op = f.accepted(c, &session, &p);
    f.ops(c.wb, c.tab, &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    assert_eq!(f.state(c.wb).await, before);
    assert_eq!(f.audited().await, vec![]);
}

#[tokio::test]
async fn mask_added_after_preview_writes_nothing() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!((&p["masked"], &p["unknown"]), (&json!([]), &json!([])));
    changed_since(&f, &c, f.mask("salary")).await;
    // Reviewed again, the column stays out.
    let r = f.extract(&c, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["skipped"], json!(["salary"]));
    assert_eq!(r["extract"]["columns"], 2);
    let all = f.inputs(c.wb, "s1").await;
    assert!(
        !all.iter()
            .any(|(_, _, i)| i == "salary" || i.contains("00.50")),
        "{all:?}"
    );
}

#[tokio::test]
async fn a_masked_column_must_be_named_and_is_never_accepted() {
    let f = fixture().await;
    f.mask("salary").await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(p["masked"], json!(["salary"]));
    assert_eq!((&p["columns"], &p["cells"]), (&json!(2), &json!(14)));
    let review = p["review"].as_str().unwrap();
    let before = f.state(c.wb).await;
    for (skip, accept) in [(&[][..], &[][..]), (&[], &["salary"]), (&["id"], &[])] {
        for c in [c.clone(), c.clone().explode()] {
            let p = f.preview(&c, &session, &f.a_tok).await.ok();
            let op = c.op(&session, p["review"].as_str().unwrap(), skip, accept);
            f.ops(c.wb, "s1", &f.a_tok, json!([op]))
                .await
                .is(409, "extract_review_changed");
        }
    }
    assert_eq!(f.state(c.wb).await, before);
    let op = c.op(&session, review, &["salary"], &[]);
    f.ops(c.wb, "s1", &f.a_tok, json!([op])).await.ok();
}

#[tokio::test]
async fn an_unknown_mask_is_not_no_mask() {
    let f = fixture().await;
    f.undelegate().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(p["unknown"], json!(["id", "region", "salary"]));
    assert_eq!((&p["masked"], &p["columns"]), (&json!([]), &json!(3)));
    let review = p["review"].as_str().unwrap();
    let before = f.state(c.wb).await;
    for accept in [&[][..], &["id", "region"]] {
        let op = c.op(&session, review, &[], accept);
        f.ops(c.wb, "s1", &f.a_tok, json!([op]))
            .await
            .is(409, "extract_review_changed");
    }
    assert_eq!(f.state(c.wb).await, before);
    // Each is accepted or left out.
    let op = c.op(&session, review, &["salary"], &["id", "region"]);
    f.audited().await;
    let r = f.ops(c.wb, "s1", &f.a_tok, json!([op])).await.ok();
    assert_eq!(r["extract"]["skipped"], json!(["salary"]));
    let audit = f.audited().await;
    assert_eq!(
        (&audit[0].1["unknown"], &audit[0].1["skipped"]),
        (&json!(2), &json!(1))
    );
}

#[tokio::test]
async fn a_calculated_column_is_masked_like_what_it_reads() {
    let f = fixture().await;
    f.mask("salary").await;
    let mut t = f.table("orders", "Orders");
    t["calculated"] = json!([
        { "id": "c_1", "name": "Double", "formula": "=[salary]*2" },
        { "id": "c_2", "name": "Next", "formula": "=[id]+1" }
    ]);
    let c = f.case(vec![t]).await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(p["masked"], json!(["salary", "c_1"]));
    assert_eq!(p["unknown"], json!([]));
}

#[tokio::test]
async fn a_changed_row_count_or_table_is_reviewed_again() {
    let f = fixture().await;
    let c = f.orders().await;
    changed_since(&f, &c, async {
        f.engine
            .rows
            .lock()
            .unwrap()
            .push(vec![json!(7), json!("east"), json!("1.00")]);
    })
    .await;
    changed_since(&f, &c, async {
        f.engine.columns.lock().unwrap()[1].name = "area".into();
    })
    .await;
    // The table's settings: someone hides a column (not part of the session's fingerprint).
    changed_since(&f, &c, async {
        let mut t = f.table("orders", "Orders");
        t["columns"] = json!([{ "id": "id", "hidden": true, "width": 100,
                                "format": { "kind": "general" } }]);
        let op = json!([{ "op": "object_update", "object": t }]);
        f.ops(c.wb, "s1", &f.owner_tok, op).await.ok();
    })
    .await;
}

/// A session of the table as it was before its filter changed.
#[tokio::test]
async fn a_session_from_before_the_table_changed_is_expired() {
    let f = fixture().await;
    let c = f.orders().await;
    let old = f.session(&c, &f.a_tok).await;
    let mut t = f.table("orders", "Orders");
    t["filters"] = json!([{ "column": "region", "op": "eq", "values": ["north"] }]);
    let update = json!([{ "op": "object_update", "object": t }]);
    f.ops(c.wb, "s1", &f.a_tok, update).await.ok();
    refused(&f, &c, &old, &f.a_tok, 410, "session_expired").await;
}

#[tokio::test]
async fn a_new_label_alone_is_reviewed_again() {
    let f = fixture().await;
    let c = f.orders().await;
    changed_since(&f, &c, async {
        let mut t = f.table("orders", "Orders");
        t["columns"] = json!([{ "id": "salary", "label": "Pay", "hidden": false, "width": 90,
                                "format": { "kind": "general" } }]);
        let update = json!([{ "op": "object_update", "object": t }]);
        f.ops(c.wb, "s1", &f.a_tok, update).await.ok();
    })
    .await;
}

#[tokio::test]
async fn a_review_is_for_its_sheet_cell_and_header() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let mut sheet = c.clone();
    sheet.tab = "s2";
    let before = f.state(c.wb).await;
    for other in [
        sheet,
        c.clone().at(1, 5),
        c.clone().at(0, 6),
        c.clone().bare(),
    ] {
        let op = f.accepted(&other, &session, &p);
        f.ops(c.wb, other.tab, &f.a_tok, json!([op]))
            .await
            .is(409, "extract_review_changed");
    }
    assert_eq!(f.state(c.wb).await, before);
    let op = f.accepted(&c, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op])).await.ok();
}

#[tokio::test]
async fn the_refresh_point_is_resolved_at_preview_and_again_at_the_write() {
    let f = fixture().await;
    let c = f.orders().await;
    let refresh = |path: &'static str, method: &'static str, body| {
        let f = &f;
        async move {
            f.call(
                method,
                &format!("/{}/refresh{path}", c.wb),
                &f.owner_tok,
                body,
            )
            .await
            .ok()
        }
    };
    let manual = json!({ "mode": "manual", "schedule": null, "enabled": true });
    refresh("", "PUT", Some(manual)).await; // the point is snapshot 1
    *f.engine.snap.lock().unwrap() = 2;
    // Read at the point, not at the latest, though the table has newer data.
    f.extract(&c, &f.a_tok).await.ok();
    let reads = f.engine.reads();
    assert!(
        reads.last().unwrap().1.contains("FOR VERSION AS OF 1"),
        "{reads:?}"
    );
    // A personal refresh shows the latest, but everyone's cells come from the point.
    let own = f
        .call(
            "POST",
            &format!("/{}/tabs/orders/refresh", c.wb),
            &f.a_tok,
            None,
        )
        .await
        .ok();
    let c2 = c.clone().at(20, 0);
    f.extract_in(&c2, &own["session"], &f.a_tok).await.ok();
    assert!(f
        .engine
        .reads()
        .last()
        .unwrap()
        .1
        .contains("FOR VERSION AS OF 1"));
    // The point moves between the preview and the click.
    changed_since(&f, &c.clone().at(40, 0), async {
        assert_eq!(refresh("/run", "POST", None).await["state"], "ok");
    })
    .await;
    f.extract(&c.clone().at(40, 0), &f.a_tok).await.ok();
    assert!(f
        .engine
        .reads()
        .last()
        .unwrap()
        .1
        .contains("FOR VERSION AS OF 2"));
}

#[tokio::test]
async fn without_a_refresh_point_the_sessions_snapshot_is_read() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    *f.engine.snap.lock().unwrap() = 2;
    let op = f.accepted(&c, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op])).await.ok();
    assert!(f.engine.reads()[0].1.contains("FOR VERSION AS OF 1"));
}

#[tokio::test]
async fn rows_added_or_gone_while_reading_write_nothing() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let before = f.state(c.wb).await;
    f.engine
        .late_rows
        .lock()
        .unwrap()
        .push(vec![json!(7), json!("x"), json!("1")]);
    let op = f.accepted(&c, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op.clone()]))
        .await
        .is(409, "extract_review_changed");
    // One row fewer than counted.
    *f.engine.short.lock().unwrap() = true;
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    assert_eq!(f.state(c.wb).await, before);
}

// ── data ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn two_people_extract_their_own_rows() {
    let f = fixture().await;
    let north: Vec<Row> = f.engine.rows.lock().unwrap()[..2].to_vec();
    f.engine.rows_for.lock().unwrap().insert(f.a, north);
    let c = f.orders().await;
    let a = f.extract(&c, &f.a_tok).await.ok();
    let b = f.extract(&c.clone().at(0, 20), &f.b_tok).await.ok();
    assert_eq!(
        (&a["extract"]["rows"], &b["extract"]["rows"]),
        (&json!(2), &json!(6))
    );
    // Every row was read as the person who clicked, never as the owner.
    let who: Vec<_> = f.engine.reads().into_iter().map(|(w, _)| w).collect();
    assert_eq!(who, vec![f.a, f.b]);
}

fn block(cells: &[(u64, u64, String)], c0: u64) -> Vec<(u64, u64, &str)> {
    cells
        .iter()
        .filter(|(_, c, _)| *c >= c0)
        .map(|(r, c, i)| (*r, *c - c0, i.as_str()))
        .collect()
}

#[tokio::test]
async fn source_text_never_becomes_a_formula() {
    let f = fixture().await;
    let texts = [
        "=1+1",
        "+1",
        "-1",
        "@x",
        "'x",
        "\t=1+1",
        "\t=A1",
        " =A1",
        "=HYPERLINK(\"http://x\",\"y\")",
        "TRUE",
        "false",
        "2024-01-02",
        "10%",
        "1e5",
        "inf",
        "NaN",
        "Infinity",
        "#REF!",
        "$5",
        "plain",
        "Đà Nẵng",
        " spaced ",
        "{=A1}",
        "0123",
    ];
    f.engine.set(
        vec![col("t", "varchar")],
        texts.iter().map(|t| vec![json!(t)]).collect(),
    );
    let c = f.orders().await.bare();
    f.extract(&c, &f.a_tok).await.ok();
    let cells = f.cells(c.wb, "s1").await;
    for (r, t) in texts.iter().enumerate() {
        let cell = cells
            .iter()
            .find(|x| x["r"] == r && x["c"] == 5)
            .unwrap_or_else(|| panic!("no cell for {t:?}"));
        assert_eq!(
            cell["v"],
            json!({ "t": "s", "v": t }),
            "{t:?} as {}",
            cell["i"]
        );
        assert!(!cell["i"].as_str().unwrap().starts_with('='), "{cell}");
    }
}

#[tokio::test]
async fn long_ids_keep_every_digit() {
    let f = fixture().await;
    f.engine.set(
        vec![col("id", "decimal(38, 0)"), col("wide", "decimal(38, 7)")],
        vec![
            vec![json!("12345678901234567890"), json!("1234567890.1234567")],
            vec![json!("123456789012345"), json!("1.5000000")],
        ],
    );
    let c = f.orders().await.bare();
    let r = f.extract(&c, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["long_numbers"], 2);
    let cells = f.cells(c.wb, "s1").await;
    let v = |r: u64, c: u64| {
        let x = cells.iter().find(|x| x["r"] == r && x["c"] == c).unwrap();
        x["v"].clone()
    };
    assert_eq!(v(0, 5), json!({ "t": "s", "v": "12345678901234567890" }));
    assert_eq!(v(0, 6), json!({ "t": "s", "v": "1234567890.1234567" }));
    assert_eq!(v(1, 5), json!({ "t": "n", "v": "123456789012345" }));
    assert_eq!(v(1, 6), json!({ "t": "n", "v": "1.5" }));
}

#[tokio::test]
async fn dates_booleans_nulls_and_long_text_convert() {
    let f = fixture().await;
    let long = "x".repeat(32_768);
    f.engine.set(
        vec![
            col("d", "date"),
            col("ts", "timestamp(3)"),
            col("b", "boolean"),
            col("t", "varchar"),
            col("x", "double"),
        ],
        vec![
            vec![
                json!("2024-01-02"),
                json!("2024-01-02 12:00:00.000"),
                json!(true),
                json!(long),
                json!(0.1),
            ],
            vec![
                json!("1899-12-31"),
                Value::Null,
                json!(false),
                Value::Null,
                json!("NaN"),
            ],
        ],
    );
    let c = f.orders().await.bare();
    let r = f.extract(&c, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["truncated"], 1);
    let cells = f.cells(c.wb, "s1").await;
    let at = |r: u64, c: u64| cells.iter().find(|x| x["r"] == r && x["c"] == c).cloned();
    assert_eq!(at(0, 5).unwrap()["i"], "45293");
    assert_eq!(at(0, 5).unwrap()["f"], "2024-01-02");
    assert_eq!(at(0, 6).unwrap()["f"], "2024-01-02 12:00:00");
    assert_eq!(at(0, 7).unwrap()["v"], json!({ "t": "b", "v": true }));
    assert_eq!(at(0, 8).unwrap()["v"]["v"].as_str().unwrap().len(), 32_767);
    assert_eq!(
        at(1, 5).unwrap()["v"],
        json!({ "t": "s", "v": "1899-12-31" })
    );
    assert!(
        at(1, 6).is_none() && at(1, 8).is_none(),
        "NULL stores no cell"
    );
    assert_eq!(at(1, 9).unwrap()["v"]["v"], "#NUM!");
}

/// 512 texts of 32,767 characters are 512 bytes under 16 MB; one more is over.
#[tokio::test]
async fn text_over_16_mb_is_refused() {
    let f = fixture().await;
    let long = "x".repeat(32_767);
    let rows = |n: usize| (0..n).map(|_| vec![json!(long)]).collect::<Vec<Row>>();
    f.engine.set(vec![col("t", "varchar")], rows(513));
    let c = f.orders().await.bare();
    let before = f.state(c.wb).await;
    let r = f.extract(&c, &f.a_tok).await;
    r.is(413, "extract_too_large");
    assert_eq!(
        r.body["error"],
        "This table has more than 16 MB of text. Add a filter or hide columns."
    );
    assert_eq!(r.body["details"], json!({ "max_bytes": 16_777_216 }));
    assert_eq!(f.state(c.wb).await, before);
    f.engine.set(vec![col("t", "varchar")], rows(512));
    f.extract(&c, &f.a_tok).await.ok();
}

#[tokio::test]
async fn a_nul_character_is_removed_and_counted() {
    let f = fixture().await;
    let text = |v: &str| vec![json!(v)];
    f.engine.set(
        vec![col("t", "varchar")],
        vec![text("a\u{0}b"), text("\u{0}=1+1"), text("\u{0}"), text("c")],
    );
    let c = f.orders().await.bare();
    let r = f.extract(&c, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["truncated"], 3);
    let all = f.inputs(c.wb, "s1").await;
    assert_eq!(block(&all, 5), [(0, 0, "ab"), (1, 0, "'=1+1"), (3, 0, "c")]);
}

#[tokio::test]
async fn a_number_format_waiting_on_an_empty_cell_does_not_change_the_value() {
    let f = fixture().await;
    f.engine.set(vec![col("n", "bigint")], vec![vec![json!(5)]]);
    let c = f.orders().await.bare();
    let percent = json!([{ "op": "format", "range": { "r0": 0, "c0": 5, "r1": 0, "c1": 5 },
                           "style": { "num_fmt": "0%", "fill": "#ff0000" } }]);
    f.ops(c.wb, "s1", &f.a_tok, percent).await.ok();
    let before = f.state(c.wb).await.1;
    let done = f.extract(&c, &f.a_tok).await.ok();
    let cells = f.cells(c.wb, "s1").await;
    let cell = cells.iter().find(|x| x["c"] == 5).unwrap();
    assert_eq!(cell["v"], json!({ "t": "n", "v": "5" }), "{cell}");
    assert!(cell["f"].is_null(), "no text of a format: {cell}");
    f.ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    assert_eq!(f.state(c.wb).await.1, before, "the format is back");
}

#[tokio::test]
async fn exactly_100_000_cells_pass_and_one_more_fails() {
    let f = fixture().await;
    let rows = |n: usize| (0..n).map(|i| vec![json!(i)]).collect::<Vec<Row>>();
    f.engine.set(vec![col("n", "bigint")], rows(100_000));
    // One cell over, by the header; the preview says so and the write is refused unread.
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(
        (&p["cells"], &p["max_cells"]),
        (&json!(100_001), &json!(100_000))
    );
    let before = f.state(c.wb).await;
    let op = f.accepted(&c, &session, &p);
    let r = f.ops(c.wb, "s1", &f.a_tok, json!([op])).await;
    r.is(413, "extract_too_large");
    assert_eq!(
        r.body["error"],
        "This table has 100,001 cells. You can extract up to 100,000; add a filter or hide columns."
    );
    assert_eq!(f.state(c.wb).await, before);
    assert!(f.engine.reads().is_empty());
    let r = f.extract(&c.clone().bare(), &f.a_tok).await.ok();
    assert_eq!(
        (&r["extract"]["rows"], &r["reload"]),
        (&json!(100_000), &json!(true))
    );
}

#[tokio::test]
async fn rows_and_calculated_columns_match_the_window() {
    let f = fixture().await;
    let mut t = f.table("orders", "Orders");
    t["calculated"] = json!([{ "id": "c_1", "name": "Next", "formula": "=[id]+1" }]);
    t["columns"] = json!([
        { "id": "salary", "hidden": true, "width": 100, "format": { "kind": "general" } },
        { "id": "region", "label": "Area", "hidden": false, "width": 100,
          "format": { "kind": "general" } }
    ]);
    t["order"] = json!(["c_1", "region", "id"]);
    t["filters"] = json!([{ "column": "region", "op": "eq", "values": ["north"] }]);
    t["sort"] = json!([{ "column": "region", "dir": "desc" }]);
    let c = f.case(vec![t]).await;
    // The engine answers a calculated column as value, error, rank.
    for (i, row) in f.engine.rows.lock().unwrap().iter_mut().enumerate() {
        row.extend([json!(i + 2), Value::Null, json!(0)]);
    }
    let session = f.session(&c, &f.a_tok).await;
    let w = f
        .call(
            "POST",
            &format!("/{}/tabs/orders/window", c.wb),
            &f.a_tok,
            Some(json!({ "offset": 0, "limit": 100, "session": session })),
        )
        .await
        .ok();
    let window_sql = f.engine.log.lock().unwrap().last().unwrap().1.clone();
    f.extract_in(&c, &session, &f.a_tok).await.ok();
    let cells = f.cells(c.wb, "s1").await;
    let got = |r: usize, col: u64| {
        let x = cells.iter().find(|x| x["r"] == r && x["c"] == col).unwrap();
        x["v"]["v"].clone()
    };
    assert_eq!(
        [got(0, 5), got(0, 6), got(0, 7)],
        [json!("Next"), json!("Area"), json!("id")]
    );
    let rows = w["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for (i, row) in rows.iter().enumerate() {
        // The window has every column: id, region, salary, c_1.
        let want = [&row[3]["v"], &row[1]["v"], &row[0]["v"]];
        assert_eq!(
            [&got(i + 1, 5), &got(i + 1, 6), &got(i + 1, 7)],
            want,
            "row {i}"
        );
    }
    assert!(
        !cells.iter().any(|x| x["c"] == 8),
        "the hidden column stays out"
    );
    // Same relation, filter and order as the window; only the paging differs.
    let read = f.engine.reads().last().unwrap().1.clone();
    let tail = |s: &str| {
        let from = &s[s.find(" FROM ").unwrap()..];
        let end = ["OFFSET", "LIMIT"]
            .iter()
            .filter_map(|k| from.find(k))
            .min();
        from[..end.unwrap_or(from.len())].trim().to_string()
    };
    let (read, window_sql) = (tail(&read), tail(&window_sql));
    let (read, order) = read.rsplit_once("ORDER BY").unwrap();
    let (window, window_order) = window_sql.rsplit_once("ORDER BY").unwrap();
    assert_eq!(read, window);
    // The first screen does not wait for the proven key, which only cuts the order short.
    assert!(window_order.starts_with(order), "{order} / {window_order}");
    assert!(
        order.contains(r#""region""#) && order.contains(r#""id""#),
        "rows of one region come in the order of the key: {order}"
    );
}

#[tokio::test]
async fn target_overlap_is_refused() {
    let f = fixture().await;
    let pivot = json!({ "type": "pivot", "id": "p1", "name": "Pivot 1", "anchor": { "r": 30, "c": 5 },
        "viz": { "source": { "tab": "orders" }, "viz_type": "pivot_table", "params": { "version": 2,
            "spec": { "metrics": ["sum:id"], "dimensions": ["region"], "columns": [], "filters": [],
                      "orderby": [], "row_limit": 100, "rollup_groups": [], "temporal_units": {} },
            "settings": {} }, "filters": [] } });
    let c = f.case(vec![f.table("orders", "Orders"), pivot]).await;
    let ops = json!([{ "op": "set", "r": 12, "c": 6, "input": "x" },
                     { "op": "merge", "range": { "r0": 20, "c0": 6, "r1": 20, "c1": 7 }, "mode": "all" }]);
    f.ops(c.wb, "s1", &f.owner_tok, ops).await.ok();
    let rng =
        |r0: u32, c0: u32, r1: u32, c1: u32| json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 });
    for (at, kind, range, name, text) in [
        (
            (10, 5),
            "cells",
            rng(12, 6, 12, 6),
            Value::Null,
            "G13 is not empty.",
        ),
        (
            (18, 5),
            "merge",
            rng(20, 6, 20, 7),
            Value::Null,
            "G21:H21 is not empty.",
        ),
        (
            (2, 1),
            "object",
            rng(0, 0, 3, 2),
            json!("Orders"),
            "A1:C4 is not empty.",
        ),
        (
            (29, 4),
            "object",
            rng(30, 5, 30, 5),
            json!("Pivot 1"),
            "F31 is not empty.",
        ),
    ] {
        let c = c.clone().at(at.0, at.1);
        let session = f.session(&c, &f.a_tok).await;
        let p = f.preview(&c, &session, &f.a_tok).await.ok();
        assert_eq!(
            p["blocked_by"],
            json!({ "kind": kind, "range": range, "name": name })
        );
        let before = f.state(c.wb).await;
        let op = f.accepted(&c, &session, &p);
        let r = f.ops(c.wb, "s1", &f.a_tok, json!([op])).await;
        r.is(409, "extract_target_not_empty");
        assert_eq!(r.body["details"]["range"], range);
        assert!(
            r.body["error"].as_str().unwrap().starts_with(text),
            "{}",
            r.body
        );
        assert_eq!(f.state(c.wb).await, before);
    }
    // Off the sheet's edge, and past the workspace's rows.
    f.setting("max_sheet_rows", json!(1000)).await;
    for at in [(0, 700), (995, 5)] {
        let c = c.clone().at(at.0, at.1);
        let session = f.session(&c, &f.a_tok).await;
        let p = f.preview(&c, &session, &f.a_tok).await.ok();
        assert_eq!(p["blocked_by"]["kind"], "sheet_edge", "{p}");
        let op = f.accepted(&c, &session, &p);
        f.ops(c.wb, "s1", &f.a_tok, json!([op]))
            .await
            .is(400, "invalid_op");
    }
}

#[tokio::test]
async fn edit_during_the_query_answers_409() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    *f.engine.hold.lock().unwrap() = Some((entered.clone(), release.clone()));
    let op = json!([f.accepted(&c, &session, &p)]);
    let (r, ()) = tokio::join!(f.ops(c.wb, "s1", &f.a_tok, op), async {
        // The query runs without the workbook's model: another edit gets through.
        entered.notified().await;
        let edit = json!([{ "op": "set", "r": 50, "c": 0, "input": "mine" }]);
        f.ops(c.wb, "s1", &f.owner_tok, edit).await.ok();
        release.notify_one();
    });
    r.is(409, "version_conflict");
    assert_eq!(
        f.inputs(c.wb, "s1").await,
        vec![(50, 0, "mine".to_string())]
    );
}

#[tokio::test]
async fn the_edit_lease_is_needed_and_asked_before_the_source() {
    let f = fixture().await;
    let c = f.orders().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let start = json!({ "client": uuid::Uuid::new_v4() });
    f.call(
        "POST",
        &format!("/{}/edit/start", c.wb),
        &f.b_tok,
        Some(start),
    )
    .await
    .ok();
    let before = f.state(c.wb).await;
    let calls = f.engine.calls();
    let op = f.accepted(&c, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op.clone()]))
        .await
        .is(409, "edit_locked");
    let rev = f.rev(c.wb).await.to_string();
    let lease = uuid::Uuid::new_v4().to_string();
    let extra = [("x-egret-sheet-lease", lease.as_str())];
    f.ops_at(c.wb, "s1", &f.a_tok, &rev, &extra, json!([op]))
        .await
        .is(409, "edit_lost");
    assert_eq!(f.engine.calls(), calls, "nothing was read");
    assert_eq!(f.state(c.wb).await, before);
}

#[tokio::test]
async fn workbook_over_200k_cells_is_refused() {
    let f = fixture().await;
    let c = f.orders().await;
    f.setting("max_cells", json!(20)).await;
    let before = f.state(c.wb).await;
    let r = f.extract(&c, &f.a_tok).await; // 21 cells
    r.is(413, "sheet_too_large");
    assert_eq!(
        (&r.body["details"]["would"], f.state(c.wb).await),
        (&json!(21), before)
    );
    f.setting("max_cells", json!(21)).await;
    f.extract(&c, &f.a_tok).await.ok();
}

#[tokio::test]
async fn edge_cases_of_the_block() {
    let f = fixture().await;
    let c = f.orders().await;
    // Zero rows: the header alone; without it there is nothing to write.
    f.engine.rows_for.lock().unwrap().insert(f.b, Vec::new());
    f.extract(&c, &f.b_tok).await.ok();
    let all = f.inputs(c.wb, "s1").await;
    assert_eq!(
        block(&all, 5),
        vec![(0, 0, "id"), (0, 1, "region"), (0, 2, "salary")]
    );
    let none = c.clone().at(5, 5).bare();
    let session = f.session(&none, &f.b_tok).await;
    let p = f.preview(&none, &session, &f.b_tok).await.ok();
    assert_eq!((&p["range"], &p["cells"]), (&Value::Null, &json!(0)));
    f.extract(&none, &f.b_tok).await.is(400, "invalid_op");
    // Another sheet of the workbook, header off.
    let mut there = c.clone().at(0, 0).bare();
    there.tab = "s2";
    f.extract(&there, &f.a_tok).await.ok();
    let s2 = f.inputs(c.wb, "s2").await;
    assert_eq!(
        (s2.len(), s2[0].2.as_str(), s2[1].2.as_str()),
        (18, "1", "north")
    );
    // A table that fills its sheet has no free cell on it, but extracts to another.
    let mut t = f.table("orders", "Orders");
    t["fill_sheet"] = json!(true);
    let full = f.case(vec![t]).await;
    f.extract(&full, &f.a_tok)
        .await
        .is(409, "extract_target_not_empty");
    let mut there = full.clone();
    there.tab = "s2";
    f.extract(&there, &f.a_tok).await.ok();
}

#[tokio::test]
async fn all_columns_masked_and_duplicate_labels() {
    let f = fixture().await;
    let mut t = f.table("orders", "Orders");
    let same = |id: &str| {
        json!({ "id": id, "label": "=Same", "hidden": false, "width": 90,
                                  "format": { "kind": "general" } })
    };
    t["columns"] = json!([same("id"), same("region")]);
    let c = f.case(vec![t]).await;
    f.extract(&c, &f.a_tok).await.ok();
    let all = f.inputs(c.wb, "s1").await;
    assert_eq!(
        block(&all, 5)[..3],
        [(0, 0, "'=Same"), (0, 1, "'=Same"), (0, 2, "salary")]
    );
    for column in ["id", "region", "salary"] {
        f.mask(column).await;
    }
    for c in [c.clone().at(20, 5), c.clone().explode()] {
        let session = f.session(&c, &f.a_tok).await;
        let p = f.preview(&c, &session, &f.a_tok).await.ok();
        assert_eq!((&p["columns"], &p["range"]), (&json!(0), &Value::Null));
        let before = f.state(c.wb).await;
        f.extract(&c, &f.a_tok).await.is(400, "invalid_op");
        assert_eq!(f.state(c.wb).await, before);
    }
}

#[tokio::test]
async fn a_sql_table_opens_without_a_session_and_needs_every_column_accepted() {
    let f = fixture().await;
    let mut t = f.table("orders", "Orders");
    t["source"] = json!({ "type": "sql", "database_id": f.database, "sql": "SELECT 1 AS id" });
    let c = f.case(vec![t]).await;
    let session = f.session(&c, &f.a_tok).await;
    assert_eq!(session, Value::Null);
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(p["unknown"], json!(["id", "region", "salary"]));
    let op = c.op(&session, p["review"].as_str().unwrap(), &[], &[]);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    f.extract(&c, &f.a_tok).await.ok();
}

#[tokio::test]
async fn undo_clears_the_block_and_redo_writes_the_same_cells() {
    let f = fixture().await;
    f.engine.set(
        vec![col("id", "bigint"), col("day", "date")],
        vec![
            vec![json!(1), json!("2024-01-02")],
            vec![json!(2), Value::Null],
        ],
    );
    let c = f.orders().await;
    // A colour already on an empty target cell stays, and is there again after an undo.
    let red = json!([{ "op": "format", "range": { "r0": 1, "c0": 6, "r1": 1, "c1": 6 },
                       "style": { "fill": "#ff0000" } }]);
    f.ops(c.wb, "s1", &f.a_tok, red).await.ok();
    let empty = f.state(c.wb).await.1;
    let done = f.extract(&c, &f.a_tok).await.ok();
    let full = f.state(c.wb).await.1;
    assert_ne!(full, empty);
    let calls = f.engine.calls();
    let undone = f
        .ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    assert_eq!(f.state(c.wb).await.1, empty, "content hash and all");
    f.ops(c.wb, "s1", &f.a_tok, undone["inverse"].clone())
        .await
        .ok();
    assert_eq!(f.state(c.wb).await.1, full);
    assert_eq!(f.engine.calls(), calls);
}

/// Undo and redo each fit in one request: at most 500 ops, and an undo that writes the same cells
/// twice (clear, then styles) counts them once.
#[tokio::test]
async fn undo_and_redo_of_many_dated_rows_fit_in_one_request() {
    let f = fixture().await;
    let days = |n: usize| {
        (0..n)
            .map(|i| {
                vec![
                    json!(i),
                    json!("2024-01-02"),
                    json!("text"),
                    json!("2024-02-02"),
                ]
            })
            .collect::<Vec<Row>>()
    };
    let columns = ["bigint", "date", "varchar", "date"].iter().enumerate();
    let columns = columns.map(|(i, ty)| col(&format!("k{i}"), ty)).collect();
    f.engine.set(columns, days(600));
    let c = f.orders().await;
    let fill = json!([{ "op": "format", "range": { "r0": 0, "c0": 5, "r1": 300, "c1": 6 },
                        "style": { "fill": "#ff0000" } }]);
    f.ops(c.wb, "s1", &f.a_tok, fill).await.ok();
    let step = |ops: Value| {
        let f = &f;
        async move {
            let n = ops.as_array().unwrap().len();
            assert!(n <= 20, "{n} ops");
            let r = f.ops(c.wb, "s1", &f.a_tok, ops).await.ok();
            (r["inverse"].clone(), f.state(c.wb).await.1)
        }
    };
    let empty = f.state(c.wb).await.1;
    let done = f.extract(&c, &f.a_tok).await.ok();
    let full = f.state(c.wb).await.1;
    let (redo, state) = step(done["inverse"].clone()).await;
    assert_eq!(state, empty);
    let (undo, state) = step(redo).await;
    assert_eq!(state, full);
    assert_eq!(step(undo).await.1, empty);

    // 80,000 cells: more than half of what one request may touch.
    f.engine.rows.lock().unwrap().clone_from(&days(20_000));
    let c = f.orders().await.bare();
    let done = f.extract(&c, &f.a_tok).await.ok();
    let undone = f
        .ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    f.ops(c.wb, "s1", &f.a_tok, undone["inverse"].clone())
        .await
        .ok();
}

#[tokio::test]
async fn comments_on_the_target_stay() {
    let f = fixture().await;
    let c = f.orders().await;
    let th = comment(&f, &c, 1, 6).await;
    let done = f.extract(&c, &f.a_tok).await.ok();
    assert_eq!(place(&f, th).await, ("s1".into(), Some(1), Some(6), None));
    f.ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    assert_eq!(place(&f, th).await, ("s1".into(), Some(1), Some(6), None));
}

type Place = (String, Option<i32>, Option<i32>, Option<String>);

async fn comment(f: &F, c: &Case, row: u32, column: u32) -> uuid::Uuid {
    let body = json!({ "rev": f.rev(c.wb).await, "body": "hi", "mentions": [],
                       "anchor": { "kind": "cell", "tab": "s1", "r": row, "c": column } });
    let r = f
        .call("POST", &format!("/{}/comments", c.wb), &f.a_tok, Some(body))
        .await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.body["id"].as_str().unwrap().parse().unwrap()
}

async fn place(f: &F, thread: uuid::Uuid) -> Place {
    sqlx::query_as("SELECT tab, r, c, detached FROM sheets.comment_threads WHERE id = $1")
        .bind(thread)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

// ── explode ─────────────────────────────────────────────────────────────────

fn objects(doc: &Value) -> Vec<&str> {
    let list = doc["tabs"][0]["objects"].as_array();
    list.map(|l| l.iter().map(|o| o["id"].as_str().unwrap()).collect())
        .unwrap_or_default()
}

/// Tables `under`, `orders` (at A1) and `above`, in that stacking order.
async fn stacked(f: &F) -> Case {
    let place = |id: &str, c: u32| {
        let mut t = f.table(id, id);
        t["anchor"] = json!({ "r": 0, "c": c });
        t
    };
    f.case(vec![
        place("under", 10),
        f.table("orders", "Orders"),
        place("above", 20),
    ])
    .await
    .explode()
}

#[tokio::test]
async fn explode_replaces_the_table_in_one_edit() {
    let f = fixture().await;
    let c = stacked(&f).await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    // Its own cells are not in the way.
    assert_eq!(
        (&p["blocked_by"], &p["range"]["r1"]),
        (&Value::Null, &json!(6))
    );
    let rev = f.rev(c.wb).await;
    f.audited().await;
    let r = f.extract_in(&c, &session, &f.a_tok).await.ok();
    assert_eq!(f.rev(c.wb).await, rev + 1);
    assert_eq!(objects(&f.get(c.wb).await), ["under", "above"]);
    assert_eq!(r["objects"][0]["objects"].as_array().unwrap().len(), 2);
    let all = f.inputs(c.wb, "s1").await;
    assert_eq!(all.len(), 21);
    assert_eq!(
        block(&all, 0)[..4],
        [
            (0, 0, "id"),
            (0, 1, "region"),
            (0, 2, "salary"),
            (1, 0, "1")
        ]
    );
    let audit = f.audited().await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0].0, "sheet.explode");
}

#[tokio::test]
async fn undo_restores_the_table_and_its_stacking() {
    let f = fixture().await;
    let c = stacked(&f).await;
    let before = f.state(c.wb).await.1;
    let done = f.extract(&c, &f.a_tok).await.ok();
    f.ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    let after = f.state(c.wb).await.1;
    assert_eq!(objects(&after), ["under", "orders", "above"]);
    assert_eq!(after["tabs"][0]["objects"], before["tabs"][0]["objects"]);
    assert_eq!(f.inputs(c.wb, "s1").await, vec![]);
}

#[tokio::test]
async fn redo_does_not_query_the_source() {
    let f = fixture().await;
    let c = stacked(&f).await;
    let done = f.extract(&c, &f.a_tok).await.ok();
    let full = f.state(c.wb).await.1;
    // Whoever undoes and redoes may not even read the source any more.
    f.engine.forbidden.lock().unwrap().insert(f.a);
    let calls = f.engine.calls();
    let undone = f
        .ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    f.audited().await;
    f.ops(c.wb, "s1", &f.a_tok, undone["inverse"].clone())
        .await
        .ok();
    assert_eq!(f.state(c.wb).await.1, full);
    assert_eq!(f.engine.calls(), calls);
    let audit = f.audited().await;
    assert_eq!(
        audit.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(),
        ["sheet.update"]
    );
}

#[tokio::test]
async fn explode_with_masked_columns_needs_them_listed() {
    let f = fixture().await;
    f.mask("salary").await;
    let c = f.orders().await.explode();
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let review = p["review"].as_str().unwrap();
    let before = f.state(c.wb).await;
    let op = c.op(&session, review, &[], &[]);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    assert_eq!(f.state(c.wb).await, before);
    let op = c.op(&session, review, &["salary"], &[]);
    let r = f.ops(c.wb, "s1", &f.a_tok, json!([op])).await.ok();
    assert_eq!(r["extract"]["skipped"], json!(["salary"]));
    assert_eq!(f.inputs(c.wb, "s1").await.len(), 14);
}

#[tokio::test]
async fn formulas_reading_the_table_show_the_missing_table_error() {
    let f = fixture().await;
    let c = f.orders().await.explode();
    let formula = json!([{ "op": "set", "r": 2, "c": 9, "input": "=SUM(Orders[id])" }]);
    f.ops(c.wb, "s1", &f.a_tok, formula.clone()).await.ok();
    f.ops(c.wb, "s2", &f.a_tok, formula).await.ok();
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(p["used_by"], json!(["Sheet 1!J3", "Sheet 2!J3"]));
    f.extract(&c, &f.a_tok).await.ok();
    for tab in ["s1", "s2"] {
        let cells = f.cells(c.wb, tab).await;
        let x = cells.iter().find(|x| x["r"] == 2 && x["c"] == 9).unwrap();
        // What a formula shows after the table is deleted, too.
        let gone = json!({ "t": "e", "v": "#ERROR!", "m": "This formula could not be read" });
        assert_eq!(x["v"], gone);
        assert_eq!(x["i"], "=SUM(Orders[id])");
    }
}

#[tokio::test]
async fn a_table_a_chart_reads_is_named_and_kept() {
    let f = fixture().await;
    let chart = json!({ "type": "chart", "id": "ch", "name": "Chart 1", "anchor": { "r": 0, "c": 9 },
        "px": { "w": 400, "h": 300 }, "viz": { "source": { "tab": "orders" }, "viz_type": "bar",
            "params": { "version": 2, "spec": { "metrics": ["sum:id"], "dimensions": ["region"],
                "columns": [], "filters": [], "orderby": [], "row_limit": 100, "rollup_groups": [],
                "temporal_units": {} }, "settings": {} }, "filters": [] } });
    let c = f
        .case(vec![f.table("orders", "Orders"), chart])
        .await
        .explode();
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!(p["used_by"], json!(["Chart 1"]));
    // As deleting the table: a chart never loses its source.
    let before = f.state(c.wb).await;
    f.extract(&c, &f.a_tok).await.is(400, "invalid_input");
    assert_eq!(f.state(c.wb).await, before);
}

#[tokio::test]
async fn explode_refuses_what_is_below_and_a_table_of_another_sheet() {
    let f = fixture().await;
    let c = f.orders().await.explode();
    // The table shows 2 rows but has 6: the others would cover A7.
    let below = json!([{ "op": "set", "r": 6, "c": 0, "input": "note" }]);
    f.ops(c.wb, "s1", &f.a_tok, below).await.ok();
    let before = f.state(c.wb).await;
    let r = f.extract(&c, &f.a_tok).await;
    r.is(409, "extract_target_not_empty");
    assert_eq!(
        r.body["error"],
        "A7 is not empty. Choose another cell or clear it first."
    );
    assert_eq!(f.state(c.wb).await, before);
    let mut there = c.clone();
    there.tab = "s2";
    let session = f.session(&there, &f.a_tok).await;
    f.preview(&there, &session, &f.a_tok)
        .await
        .is(400, "invalid_op");
    let op = there.op(&session, "x", &[], &[]);
    f.ops(c.wb, "s2", &f.a_tok, json!([op]))
        .await
        .is(400, "invalid_op");
}

#[tokio::test]
async fn row_comments_leave_with_the_table_and_come_back_with_undo() {
    let f = fixture().await;
    let c = f.orders().await.explode();
    let row: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, row_key, created_by) \
         VALUES (gen_random_uuid(), $1, 'table_row', 'orders', \
                 '{\"columns\":[\"id\"],\"values\":[\"1\"]}', $2) RETURNING id",
    )
    .bind(c.wb)
    .bind(f.a)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let cell = comment(&f, &c, 8, 8).await;
    let done = f.extract(&c, &f.a_tok).await.ok();
    let gone = ("orders".into(), None, None, Some("tab_deleted".to_string()));
    assert_eq!(place(&f, row).await, gone);
    assert_eq!(place(&f, cell).await, ("s1".into(), Some(8), Some(8), None));
    f.ops(c.wb, "s1", &f.a_tok, done["inverse"].clone())
        .await
        .ok();
    assert_eq!(place(&f, row).await, ("orders".into(), None, None, None));
}

// ── audit ───────────────────────────────────────────────────────────────────

/// Keeps every log line.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn audit_has_counts_and_no_values() {
    let f = fixture().await;
    let (value, column, label) = ("zqvalue77", "zqcolumn77", "zqlabel77");
    f.engine.set(
        vec![
            col("id", "bigint"),
            col(column, "varchar"),
            col("salary", "bigint"),
        ],
        vec![vec![json!(1), json!(value), json!(5)]],
    );
    f.mask("salary").await;
    let mut t = f.table("orders", "Orders");
    t["columns"] = json!([{ "id": column, "label": label, "hidden": false, "width": 90,
                            "format": { "kind": "general" } }]);
    let c = f.case(vec![t]).await;
    f.audited().await;
    let logs = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("debug,sqlx=off")
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    tracing::info!("capture works");
    f.extract(&c, &f.a_tok).await.ok();
    f.extract(&c.clone().explode(), &f.a_tok).await.ok();
    drop(guard);
    let audit = f.audited().await;
    let want = json!({ "tab": "s1", "object": "orders", "rows": 1, "columns": 2, "cells": 4,
                       "skipped": 1, "unknown": 0, "linked": false });
    assert_eq!(audit.len(), 2, "one row per extract: {audit:?}");
    for ((action, detail), name) in audit.iter().zip(["sheet.extract", "sheet.explode"]) {
        assert_eq!(action, name);
        let mut detail = detail.clone();
        detail.as_object_mut().unwrap().remove("version");
        assert_eq!(detail, want);
    }
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("capture works"));
    for secret in [value, column, label] {
        assert!(!format!("{audit:?}").contains(secret), "{audit:?}");
        assert!(!logs.contains(secret), "{secret} was logged");
    }
}
