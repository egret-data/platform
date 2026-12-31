//! Co-editing T10 — the stream's `edits` and `resync` (plan 2026-12-28-r5-sheets-coedit-plan.md,
//! "T10"). A stream says what was typed and where, the same bytes for everyone.

mod ce_live;
mod common;
mod g4_common;
mod s5_common;

use std::collections::BTreeSet;
use std::time::Duration;

use axum::http::StatusCode;
use ce_live::*;
use common::{fixture_with, Fixture};
use egret_sheets::collab::hub::{LiveHub, StreamTimes};
use g4_common::{pivot, table, T};
use s5_common::*;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const QUIET: Duration = Duration::from_millis(600);

/// A workbook of one empty sheet that is edited together (rev 1).
async fn bench() -> (Fixture, Uuid) {
    bench_on(StreamTimes::default()).await
}

async fn bench_on(times: StreamTimes) -> (Fixture, Uuid) {
    let f = fixture_with(|st| {
        st.sheets.coedit_ready = true;
        st.sheets.doc_schema = 2;
        let gate = st.sheets.gate.clone();
        st.hub = LiveHub::new(st.db.clone(), 1000, CancellationToken::new())
            .with_gate(gate)
            .with_times(times);
    })
    .await;
    together(&f, "on").await;
    let wb = sheet_workbook(&f).await;
    (f, wb)
}

/// The sheet `s1` with a connected table and a pivot, edited together. The owner sees every row;
/// the editor has a row filter and a masked column; the viewer is refused the source.
async fn three_people() -> T {
    let t = T::with(vec![], vec![pivot("p1", 0, 0)], |st| {
        st.sheets.coedit_ready = true;
    })
    .await;
    together(&t.f, "on").await;
    t.sees(t.f.owner, &[("north", 10), ("south", 20), ("east", 30)]);
    t.sees(t.f.editor, &[("north", 0)]);
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    t
}

/// Writes that cover the kinds of op, each as `(sheet, ops)`.
fn script(source: &Value) -> Vec<(&'static str, Value)> {
    let cells = |r0, c0, r1, c1| range(r0, c0, r1, c1);
    let rule = |id: &str, r: u32| {
        json!({ "id": id, "target": { "kind": "cells", "ranges": [cells(r, 0, r, 0)] },
                "when": { "kind": "number", "op": "gt", "a": "5" }, "style": { "fill": "#ff0000" } })
    };
    let band = json!({ "id": "b1", "range": cells(20, 0, 23, 2), "first": "#ffffff",
                       "second": "#eeeeee" });
    let at = |r, c| json!({ "r": r, "c": c });
    let mut table = table("t9", "Sales", 40, 0, source.clone());
    let mut list = vec![
        ("s1", json!([put(0, 0, "a"), put(1, 0, "7")])),
        (
            "s1",
            json!([{ "op": "set_range", "r": 2, "c": 0, "inputs": [["b", "c"]] }]),
        ),
        (
            "s1",
            json!([{ "op": "set_all", "range": cells(3, 0, 3, 1), "input": "d" }]),
        ),
        (
            "s1",
            json!([{ "op": "copy", "src": { "tab": "s1", "range": cells(0, 0, 0, 0) },
                        "dst": cells(4, 0, 4, 0), "mode": "all" }]),
        ),
        (
            "s1",
            json!([{ "op": "move", "src": { "tab": "s1", "range": cells(4, 0, 4, 0) },
                        "dst": at(5, 1) }]),
        ),
        (
            "s1",
            json!([{ "op": "fill", "src": cells(1, 0, 1, 0), "dst": cells(1, 0, 2, 0),
                        "series": false }]),
        ),
        (
            "s1",
            json!([{ "op": "format", "range": cells(0, 0, 0, 0), "style": { "b": true } }]),
        ),
        (
            "s1",
            json!([{ "op": "clear", "range": cells(3, 0, 3, 1), "what": "contents" }]),
        ),
        ("s1", json!([{ "op": "insert_rows", "at": 0, "count": 1 }])),
        ("s1", json!([{ "op": "delete_rows", "at": 0, "count": 1 }])),
        ("s1", json!([{ "op": "insert_cols", "at": 0, "count": 1 }])),
        ("s1", json!([{ "op": "delete_cols", "at": 0, "count": 1 }])),
        (
            "s1",
            json!([{ "op": "resize", "rows": { "0": 40 }, "cols": {} }]),
        ),
        ("s1", json!([{ "op": "freeze", "rows": 1, "columns": 0 }])),
        (
            "s1",
            json!([{ "op": "borders", "range": cells(0, 0, 0, 0), "preset": "all",
                        "side": { "style": "thin", "color": "#000000" } }]),
        ),
        (
            "s1",
            json!([{ "op": "merge", "range": cells(10, 0, 11, 1), "mode": "all" }]),
        ),
        (
            "s1",
            json!([{ "op": "unmerge", "range": cells(10, 0, 11, 1) }]),
        ),
        (
            "s1",
            json!([{ "op": "cond_insert", "rule": rule("cf_1", 0), "at": 0 }]),
        ),
        (
            "s1",
            json!([{ "op": "cond_insert", "rule": rule("cf_2", 1), "at": 1 }]),
        ),
        (
            "s1",
            json!([{ "op": "cond_update", "rule": rule("cf_1", 2) }]),
        ),
        ("s1", json!([{ "op": "cond_move", "id": "cf_2", "to": 0 }])),
        ("s1", json!([{ "op": "cond_delete", "id": "cf_2" }])),
        ("s1", json!([{ "op": "band_set", "band": band }])),
        ("s1", json!([{ "op": "band_delete", "id": "b1" }])),
        (
            "s1",
            json!([{ "op": "object_insert", "object": table.clone() }]),
        ),
        (
            "s1",
            json!([{ "op": "object_move", "id": "t9", "anchor": at(50, 0) }]),
        ),
        (
            "s1",
            json!([{ "op": "object_resize", "id": "t9", "size": { "rows": 5, "cols": 2 } }]),
        ),
    ];
    table["name"] = json!("Sales 2");
    table["anchor"] = at(50, 0);
    table["size"] = json!({ "rows": 5, "cols": 2 });
    list.extend([
        (
            "s1",
            json!([{ "op": "object_update", "object": table.clone() }]),
        ),
        (
            "s1",
            json!([{ "op": "object_insert",
                        "object": g4_common::table("t8", "Other", 70, 0, source.clone()) }]),
        ),
        (
            "s1",
            json!([{ "op": "object_order", "id": "t8", "index": 0 }]),
        ),
        ("s1", json!([{ "op": "object_delete", "id": "t8" }])),
        (
            "s1",
            json!([{ "op": "tab_insert", "key": "s3", "name": "Three", "index": 3 }]),
        ),
        (
            "s1",
            json!([{ "op": "tab_duplicate", "from": "s3", "key": "s4", "name": "Copy",
                        "ids": {} }]),
        ),
        (
            "s1",
            json!([{ "op": "tab_rename", "key": "s3", "name": "Renamed" }]),
        ),
        ("s1", json!([{ "op": "tab_move", "key": "s3", "index": 0 }])),
    ]);
    list
}

#[tokio::test]
async fn every_receiver_gets_the_same_bytes() {
    let t = three_people().await;
    let (f, wb) = (&t.f, t.wb);
    // They do see different things.
    let mine = t.read(&f.owner_tok, "s2", None).await;
    assert_ne!(mine, t.read(&f.editor_tok, "s2", None).await);
    assert_ne!(mine, t.read(&f.viewer_tok, "s2", None).await);

    let mut streams = Vec::new();
    for tok in [&f.owner_tok, &f.editor_tok, &f.viewer_tok] {
        streams.push(open(f, wb, tok, Uuid::new_v4(), "").await.0);
    }
    let client = Uuid::new_v4();
    let mut got: [Vec<(String, String)>; 3] = Default::default();
    let mut tags = BTreeSet::new();
    for (tab, ops) in script(&f.table_source("orders")) {
        for op in ops.as_array().unwrap() {
            tags.insert(op["op"].as_str().unwrap().to_string());
        }
        let rev = write(f, wb, &f.owner_tok, client, tab, ops).await;
        for (sse, out) in streams.iter_mut().zip(&mut got) {
            let (edits, before) = sse.until("edits").await;
            assert_eq!(edits.data["rev"], rev, "{edits:?}");
            assert_eq!(edits.data["client"], json!(client));
            assert_eq!(edits.data["author"]["id"], json!(f.owner));
            let all = before.into_iter().chain([edits]);
            out.extend(
                all.filter(|f| f.event != "state")
                    .map(|f| (f.event, f.text)),
            );
        }
    }
    assert!(tags.len() >= 30, "{tags:?}");
    for (i, sse) in streams.iter_mut().enumerate() {
        let rest = sse.drain(QUIET).await.into_iter();
        got[i].extend(
            rest.filter(|f| f.event != "state")
                .map(|f| (f.event, f.text)),
        );
    }
    assert_eq!(got[0], got[1]);
    assert_eq!(got[0], got[2]);
    let edits: Vec<&String> = got[0]
        .iter()
        .filter(|(e, _)| e == "edits")
        .map(|(_, d)| d)
        .collect();
    assert_eq!(edits.len(), script(&f.table_source("orders")).len());
    // Nothing anybody typed travels.
    for typed in [
        "\"d\"", "#ff0000", "Sales", "Renamed", "Three", "amount", "north",
    ] {
        assert!(edits.iter().all(|e| !e.contains(typed)), "{typed}");
    }
}

#[tokio::test]
async fn a_rule_change_on_a_refused_table_is_silent() {
    let t = three_people().await;
    let (f, wb) = (&t.f, t.wb);
    let client = Uuid::new_v4();
    let table = g4_common::table("t9", "Sales", 40, 0, f.table_source("orders"));
    let ops = json!([{ "op": "object_insert", "object": table }]);
    write(f, wb, &f.owner_tok, client, "s1", ops).await;
    let (mut sse, _) = open(f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let rule = json!({ "id": "cf_1", "target": { "kind": "columns", "columns": ["amount"] },
                       "when": { "kind": "number", "op": "gt", "a": "5" },
                       "style": { "fill": "#ff0000" } });
    let ops = json!([{ "op": "cond_insert", "object": "t9", "rule": rule, "at": 0 }]);
    let rev = write(f, wb, &f.owner_tok, client, "s1", ops).await;
    let (edits, _) = sse.until("edits").await;
    assert_eq!(edits.data["rev"], rev);
    assert_eq!(edits.data["steps"], json!([]), "{}", edits.text);
}

// Several threads: the listener is ended and reconnects while the writer writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_event_is_lost_when_the_listener_dies() {
    let (f, wb) = bench().await;
    let mut streams = Vec::new();
    for tok in [&f.owner_tok, &f.viewer_tok] {
        streams.push(open(&f, wb, tok, Uuid::new_v4(), "").await.0);
    }
    let client = Uuid::new_v4();
    let mut wrote = Vec::new();
    for i in 0..100u32 {
        if i % 30 == 10 {
            let ended: Vec<bool> = sqlx::query_scalar(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                  WHERE application_name = $1",
            )
            .bind(f.state.hub.listener_name())
            .fetch_all(&f.db.pool)
            .await
            .unwrap();
            assert_eq!(ended, [true], "the listener was not found");
        }
        wrote.push(write(&f, wb, &f.owner_tok, client, "s1", json!([put(i, 0, "x")])).await);
    }
    for sse in &mut streams {
        let got = sse.drain(Duration::from_secs(3)).await;
        assert_eq!(edit_revs(&got), wrote);
        assert!(got.iter().all(|f| f.event != "resync"));
    }
}

#[tokio::test]
async fn from_replays_what_came_after_it() {
    let (f, wb) = bench().await;
    let client = Uuid::new_v4();
    for i in 0..3 {
        write(&f, wb, &f.owner_tok, client, "s1", json!([put(i, 0, "x")])).await;
    }
    let (mut sse, hello) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=2").await;
    assert_eq!(hello["rev"], 4);
    let got = sse.drain(QUIET).await;
    assert_eq!(edit_revs(&got), [3, 4], "{got:?}");
    // And goes on.
    write(&f, wb, &f.owner_tok, client, "s1", json!([put(9, 0, "y")])).await;
    assert_eq!(sse.until("edits").await.0.data["rev"], 5);
    // From the head there is nothing to send.
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=5").await;
    let got = sse.drain(QUIET).await;
    assert!(got.is_empty(), "{got:?}");
}

async fn resync_of(sse: &mut ce_live::Sse) -> Value {
    sse.until("resync").await.0.data
}

#[tokio::test]
async fn from_older_than_the_log_is_too_old() {
    let (f, wb) = bench().await;
    let client = Uuid::new_v4();
    for i in 0..3 {
        write(&f, wb, &f.owner_tok, client, "s1", json!([put(i, 0, "x")])).await;
    }
    sqlx::query("DELETE FROM sheets.workbook_ops WHERE workbook_id = $1 AND seq <= 3")
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=1").await;
    assert_eq!(resync_of(&mut sse).await, json!({ "reason": "too_old" }));
    let got = sse.drain(QUIET).await;
    assert!(edit_revs(&got).is_empty(), "{got:?}");
}

#[tokio::test]
async fn a_restore_says_restored() {
    let (f, wb) = bench().await;
    let client = Uuid::new_v4();
    write(&f, wb, &f.owner_tok, client, "s1", json!([put(0, 0, "x")])).await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let at = rev(&f, wb).await.to_string();
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/versions/1/restore"),
            &f.owner_tok,
            &[("If-Match", &at)],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(resync_of(&mut sse).await, json!({ "reason": "restored" }));
    let after = write(&f, wb, &f.owner_tok, client, "s1", json!([put(1, 0, "y")])).await;
    let (edits, between) = sse.until("edits").await;
    assert_eq!(edits.data["rev"], after);
    assert!(edit_revs(&between).is_empty());
}

#[tokio::test]
async fn a_rename_of_the_workbook_leaves_no_hole_in_the_log() {
    let (f, wb) = bench().await;
    let client = Uuid::new_v4();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let (s, h, v) = f
        .call_with("GET", &format!("/{wb}"), &f.owner_tok, &[], None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let at = h["etag"].to_str().unwrap().to_string();
    let body = json!({ "name": "Another name", "doc": v["doc"] });
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            &f.owner_tok,
            &[("If-Match", &at)],
            Some(body),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let renamed = rev(&f, wb).await;
    let (edits, between) = sse.until("edits").await;
    assert_eq!(edits.data["rev"], renamed);
    assert_eq!(edits.data["steps"], json!([]));
    assert!(between.iter().all(|f| f.event != "resync"));
    // A write made on the rev before the rename still lands.
    let body = json!({ "ops": [put(0, 0, "z")], "base_rev": renamed - 1, "client": client });
    let id = Uuid::new_v4().to_string();
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/s1/cells"),
            &f.owner_tok,
            &[(WRITE, &id)],
            Some(body),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_slow_reader_is_told_to_read_again_and_holds_nobody_up() {
    let (f, wb) = bench().await;
    let (mut slow, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let (mut fast, _) = open(&f, wb, &f.owner_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    let mut got = Vec::new();
    let mut wrote = Vec::new();
    for i in 0..270u32 {
        wrote.push(write(&f, wb, &f.owner_tok, client, "s1", json!([put(i, 0, "x")])).await);
        if i % 20 == 19 {
            got.extend(fast.drain(Duration::from_millis(150)).await);
        }
    }
    got.extend(fast.drain(QUIET).await);
    assert_eq!(edit_revs(&got), wrote);
    assert!(got.iter().all(|f| f.event != "resync"));

    let late = slow.drain(QUIET).await;
    let resyncs: Vec<&Value> = late
        .iter()
        .filter(|f| f.event == "resync")
        .map(|f| &f.data)
        .collect();
    assert_eq!(resyncs, [&json!({ "reason": "too_old" })]);
    assert!(edit_revs(&late).is_empty(), "{:?}", edit_revs(&late));
    let next = write(&f, wb, &f.owner_tok, client, "s1", json!([put(0, 1, "y")])).await;
    assert_eq!(slow.until("edits").await.0.data["rev"], next);
}

#[tokio::test]
async fn an_edits_author_with_a_blank_name_is_unnamed_user_never_the_email() {
    let (f, wb) = bench().await;
    sqlx::query("UPDATE users SET name = '', email = 'secret.person@example.com' WHERE id = $1")
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    write(
        &f,
        wb,
        &f.owner_tok,
        Uuid::new_v4(),
        "s1",
        json!([put(0, 0, "x")]),
    )
    .await;
    let edits = sse.until("edits").await.0.data;
    assert_eq!(
        edits["author"]["name"].as_str(),
        Some("Unnamed user"),
        "{edits}"
    );
    assert!(!edits.to_string().contains("secret"), "{edits}");
}

#[tokio::test]
async fn an_edits_author_with_an_at_sign_is_unnamed_user_never_the_email() {
    let (f, wb) = bench().await;
    sqlx::query("UPDATE users SET name = 'Lan <secret.person@example.com>', email = 'other.person@example.com' WHERE id = $1")
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    write(
        &f,
        wb,
        &f.owner_tok,
        Uuid::new_v4(),
        "s1",
        json!([put(0, 0, "x")]),
    )
    .await;
    let edits = sse.until("edits").await.0.data;
    assert_eq!(
        edits["author"]["name"].as_str(),
        Some("Unnamed user"),
        "{edits}"
    );
    assert!(!edits.to_string().contains("secret"), "{edits}");
    assert!(!edits.to_string().contains("other"), "{edits}");
}

#[tokio::test]
async fn an_edits_author_who_is_gone_stays_former_user() {
    let (f, wb) = bench().await;
    write(
        &f,
        wb,
        &f.owner_tok,
        Uuid::new_v4(),
        "s1",
        json!([put(0, 0, "x")]),
    )
    .await;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=1").await;
    let edits = sse.until("edits").await.0.data;
    assert_eq!(
        edits["author"]["name"].as_str(),
        Some("Former user"),
        "{edits}"
    );
}

#[tokio::test]
async fn turning_the_setting_is_a_resync_at_the_next_check() {
    let (f, wb) = bench_on(StreamTimes {
        recheck: Duration::from_millis(300),
        ..StreamTimes::default()
    })
    .await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    together(&f, "off").await;
    assert_eq!(resync_of(&mut sse).await, json!({ "reason": "mode" }));
    together(&f, "on").await;
    assert_eq!(resync_of(&mut sse).await, json!({ "reason": "mode" }));
}

#[tokio::test]
async fn with_one_editor_at_a_time_no_edits_are_sent() {
    let (f, wb) = bench().await;
    together(&f, "off").await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=1").await;
    let lease = take(&f, wb, &f.owner_tok, Uuid::new_v4()).await.to_string();
    let at = rev(&f, wb).await.to_string();
    // A deleted sheet is logged in both modes.
    let ops = json!([{ "op": "tab_insert", "key": "s2", "name": "Two", "index": 1 }]);
    for ops in [ops, json!([{ "op": "tab_delete", "key": "s2" }])] {
        let at = rev(&f, wb).await.to_string();
        let (s, _, v) = f
            .call_with(
                "POST",
                &format!("/{wb}/tabs/s1/cells"),
                &f.owner_tok,
                &[("If-Match", &at), ("X-Egret-Sheet-Lease", &lease)],
                Some(json!({ "ops": ops })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    assert_ne!(rev(&f, wb).await.to_string(), at);
    let got = sse.drain(QUIET).await;
    let names: BTreeSet<&str> = got.iter().map(|f| f.event.as_str()).collect();
    assert!(names.contains("rev"), "{names:?}");
    assert!(
        !names.contains("edits") && !names.contains("resync"),
        "{names:?}"
    );
}

#[tokio::test]
async fn edits_and_the_rev_beside_them_say_the_same_wait() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    write(
        &f,
        wb,
        &f.owner_tok,
        Uuid::new_v4(),
        "s1",
        json!([put(0, 0, "x")]),
    )
    .await;
    let edits = sse.until("edits").await.0;
    // Not `hello`: the write is a calculation of its own, and on a busy machine it is slow
    // enough to lengthen the wait. The `rev` of the same snapshot is sent right after.
    let rev = sse.until("rev").await.0;
    assert_eq!(rev.data["rev"], edits.data["rev"], "{rev:?}");
    assert_eq!(edits.data["refresh_min_ms"], rev.data["refresh_min_ms"]);
    assert!(edits.data["refresh_min_ms"].as_u64().unwrap() >= 250);
}

/// C6: the wait follows the last calculation of the workbook, not a fixed 1 s.
#[tokio::test]
async fn a_slow_workbook_gets_a_longer_refresh_wait() {
    let (f, slow) = bench().await;
    let quick = sheet_workbook(&f).await;
    let from = rev(&f, slow).await;
    write(
        &f,
        slow,
        &f.owner_tok,
        Uuid::new_v4(),
        "s1",
        json!([put(0, 0, "x")]),
    )
    .await;
    let ws = Uuid::new_v4();
    f.state
        .sheets
        .gate
        .run_reader(ws, slow, Duration::from_secs(5), || {
            std::thread::sleep(Duration::from_millis(300));
        })
        .await
        .unwrap();
    f.state
        .sheets
        .gate
        .run_reader(ws, quick, Duration::from_secs(5), || ())
        .await
        .unwrap();
    let (mut slow_sse, slow_hello) = open(
        &f,
        slow,
        &f.owner_tok,
        Uuid::new_v4(),
        &format!("&from={from}"),
    )
    .await;
    let (_quick_sse, quick_hello) = open(&f, quick, &f.owner_tok, Uuid::new_v4(), "").await;
    let slow_ms = slow_hello["refresh_min_ms"].as_u64().unwrap();
    let quick_ms = quick_hello["refresh_min_ms"].as_u64().unwrap();
    assert_eq!(quick_ms, 250, "a quick sheet: {quick_hello}");
    assert!(
        slow_ms > quick_ms,
        "a slow sheet waits longer: slow {slow_ms} vs quick {quick_ms}"
    );
    // The replayed writes carry the same wait as the stream's hello.
    let replay = slow_sse.until("edits").await.0;
    assert_eq!(replay.data["refresh_min_ms"], json!(slow_ms), "{replay:?}");
    let (_, edit) = f
        .call(
            "GET",
            &format!("/{slow}/edit?client={}", Uuid::new_v4()),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(edit["refresh_min_ms"], json!(slow_ms), "{edit}");
}

/// QA probe 1: the browser knows a rev before this replica does.
#[tokio::test]
async fn from_ahead_of_the_replica_is_not_sent_again() {
    let (f, wb) = bench().await;
    let client = Uuid::new_v4();
    let (mut sse, hello) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=3").await;
    assert_eq!(hello["rev"], 1);
    for i in 0..3 {
        write(&f, wb, &f.owner_tok, client, "s1", json!([put(i, 0, "x")])).await;
    }
    let got = sse.drain(QUIET).await;
    assert_eq!(edit_revs(&got), [4], "{got:?}");
    // No rev of this log: read again, and hear what comes.
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "&from=900000").await;
    assert_eq!(resync_of(&mut sse).await, json!({ "reason": "too_old" }));
    write(&f, wb, &f.owner_tok, client, "s1", json!([put(8, 0, "x")])).await;
    assert_eq!(sse.until("edits").await.0.data["rev"], 5);
}

/// QA probe 2: an editor writes under the client id of the owner's tab before the owner does.
#[tokio::test]
async fn a_copied_client_id_hides_nothing_from_its_tab() {
    let (f, wb) = bench().await;
    let tab = Uuid::new_v4();
    let (mut sse, _) = open(&f, wb, &f.owner_tok, tab, "").await;
    write(&f, wb, &f.editor_tok, tab, "s1", json!([put(0, 0, "x")])).await;
    let theirs = sse.until("edits").await.0.data;
    assert_eq!(theirs["author"]["id"], json!(f.editor));
    write(&f, wb, &f.owner_tok, tab, "s1", json!([put(1, 0, "y")])).await;
    let mine = sse.until("edits").await.0.data;
    assert_eq!(
        (&mine["author"]["id"], &mine["client"]),
        (&json!(f.owner), &json!(tab))
    );
}

#[tokio::test]
async fn the_nil_client_opens_no_stream_and_says_no_presence() {
    let (f, wb) = bench().await;
    let path = format!("/{wb}/stream?client={}", Uuid::nil());
    let (s, v) = f.call("GET", &path, &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = say(&f, wb, &f.owner_tok, at(Uuid::nil(), "s1", Value::Null)).await;
    assert_eq!(s, 400, "{v}");
}

/// C6, on a write heard live: its `edits` carry the wait of the calculation this replica last ran.
/// The write goes through another replica, so its own calculation is not the one recorded here.
#[tokio::test]
async fn a_live_edit_carries_the_wait_of_a_slow_calculation() {
    let (f, wb) = bench().await;
    let mut other = f.state.clone();
    other.sheets = Default::default();
    other.sheets.coedit_ready = true;
    other.sheets.doc_schema = 2;
    let gate = other.sheets.gate.clone();
    other.hub =
        LiveHub::new(other.db.clone(), 1000, CancellationToken::new()).with_gate(gate.clone());
    let app = egret_sheets::sheets_app(other.clone());
    let tok = &f.viewer_tok;
    let (mut sse, _) = open_on(&f, &app, &other.hub, wb, tok, Uuid::new_v4(), "").await;
    gate.record_calc(wb, Duration::from_millis(1500));
    write(
        &f,
        wb,
        &f.owner_tok,
        Uuid::new_v4(),
        "s1",
        json!([put(0, 0, "x")]),
    )
    .await;
    let edits = sse.until("edits").await.0;
    // Twice 1.5 s for the one open stream.
    assert_eq!(edits.data["refresh_min_ms"], json!(3000), "{edits:?}");
}
