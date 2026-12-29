//! G4 T6 over HTTP: edits around, into and out of a pivot's output, each with its inverse.
//! DB-gated on `egret_test`.

mod common;
mod g4_common;
mod mask_common;

use std::time::Duration;

use axum::http::StatusCode;
use egret_audit::AuditEvent;
use g4_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

/// The document as stored: definitions, anchors and the hash of every sheet's cells.
async fn stored(t: &T) -> Value {
    sqlx::query_scalar(
        "SELECT v.doc FROM sheets.workbooks w JOIN sheets.workbook_versions v \
         ON v.workbook_id = w.id AND v.version = w.version WHERE w.id = $1",
    )
    .bind(t.wb)
    .fetch_one(&t.f.db.pool)
    .await
    .unwrap()
}

/// Everything a reader of the database could find of the workbook, and its audit rows.
async fn everything(t: &T) -> String {
    let mut out = stored(t).await.to_string();
    for sql in [
        "SELECT coalesce(string_agg(to_jsonb(v)::text, ''), '') FROM sheets.workbook_versions v WHERE workbook_id = $1",
        "SELECT coalesce(string_agg(to_jsonb(c)::text, ''), '') FROM sheets.tab_contents c WHERE workbook_id = $1",
    ] {
        let text: String = sqlx::query_scalar(sql).bind(t.wb).fetch_one(&t.f.db.pool).await.unwrap();
        out += &text;
    }
    out + &format!("{:?}", t.f.drain_audit().await)
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

/// `p1` at B2 with rows a and b for everyone: B2:C5 (header, a, b, total).
async fn placed(more: Vec<Value>) -> (T, String) {
    let mut objects = vec![pivot("p1", 1, 1)];
    objects.extend(more);
    let t = T::new(objects, vec![]).await;
    let s = run_all(&t, &t.f.owner_tok, "s1").await;
    (t, s)
}

async fn run_all(t: &T, tok: &str, tab: &str) -> String {
    let (_, s) = t.open(tok, tab).await;
    t.run(tok, tab, &s, &[]).await.ok();
    s
}

/// 409 `object_overlap` that names the pivot, and nothing is stored.
async fn refused(t: &T, s: &str, op: Value, sentence: &str) {
    let (rev, doc) = (t.rev().await, stored(t).await);
    let r = t.ops(&t.f.owner_tok, "s1", Some(s), json!([op])).await;
    assert_eq!(r.0, StatusCode::CONFLICT, "{op}: {}", r.1);
    assert_eq!(r.1["code"], "object_overlap", "{op}");
    let why = r.1["details"]["reason"].as_str().unwrap();
    assert_eq!(r.1["details"]["object"], "Pivot p1", "{op}: {why}");
    assert!(why.contains(sentence), "{op}: {why}");
    assert_eq!((t.rev().await, stored(t).await), (rev, doc), "{op}");
}

/// Applies `ops`, gives the reply, and checks that the inverse brings the document back.
async fn there_and_back(t: &T, s: &str, ops: Value) -> Value {
    let doc = stored(t).await;
    let v = t.ops(&t.f.owner_tok, "s1", Some(s), ops.clone()).await.ok();
    let changed = stored(t).await;
    assert_ne!(changed, doc, "{ops} changed nothing");
    let back = t
        .ops(&t.f.owner_tok, "s1", Some(s), v["inverse"].clone())
        .await;
    let back = back.ok();
    assert_eq!(stored(t).await, doc, "{ops}, then {}", v["inverse"]);
    // And redo: the inverse of the inverse.
    t.ops(&t.f.owner_tok, "s1", Some(s), back["inverse"].clone())
        .await
        .ok();
    assert_eq!(stored(t).await, changed, "redo of {ops}");
    t.ops(&t.f.owner_tok, "s1", Some(s), v["inverse"].clone())
        .await
        .ok();
    v
}

#[tokio::test]
async fn nothing_is_written_moved_or_merged_into_a_pivot() {
    let source = json!({ "type": "table", "database_id": Uuid::nil(), "catalog": "iceberg",
                         "schema": "sales", "table": "orders" });
    let (t, s) = placed(vec![table("t2", "Near", 20, 0, source)]).await;
    let tok = t.f.owner_tok.clone();
    t.set(&tok, "s1", Some(&s), json!([[9, 0, "7"], [3, 0, "8"]]))
        .await;
    let at = "\"Pivot p1\" (B2:C5)";
    let s1 = |r: Value| json!({ "tab": "s1", "range": r });
    for op in [
        json!({ "op": "set", "r": 4, "c": 2, "input": "x" }),
        json!({ "op": "set_range", "r": 3, "c": 0, "inputs": [["1", "2"]] }),
        json!({ "op": "set_all", "range": range(0, 0, 9, 9), "input": "1" }),
        json!({ "op": "copy", "src": s1(range(9, 0, 9, 0)), "dst": range(4, 2, 4, 2), "mode": "all" }),
        json!({ "op": "move", "src": s1(range(9, 0, 9, 0)), "dst": { "r": 2, "c": 2 } }),
        json!({ "op": "fill", "src": range(3, 0, 3, 0), "dst": range(3, 0, 3, 4), "series": false }),
        json!({ "op": "object_move", "id": "t2", "anchor": { "r": 5, "c": 0 }, "to_tab": null }),
    ] {
        if op["op"] != "object_move" {
            refused(
                &t,
                &s,
                op,
                &format!(
                    "That would overlap the pivot {at}. Move the pivot or pick another place."
                ),
            )
            .await;
        }
    }
    let onto = json!({ "op": "object_move", "id": "t2", "anchor": { "r": 4, "c": 0 } });
    refused(&t, &s, onto, at).await;
    for area in [range(0, 0, 1, 1), range(2, 1, 3, 1), range(1, 1, 4, 2)] {
        refused(
            &t,
            &s,
            json!({ "op": "merge", "range": area, "mode": "all" }),
            "Pivot p1 (B2:C5)",
        )
        .await;
    }
    for (op, line) in [("insert_rows", 3), ("insert_cols", 2)] {
        let split = format!("That would split the pivot {at}");
        refused(&t, &s, json!({ "op": op, "at": line, "count": 1 }), &split).await;
    }
    for (op, line) in [
        ("delete_rows", 3),
        ("delete_rows", 4),
        ("delete_cols", 2),
        ("delete_cols", 0),
    ] {
        let cut = format!("That would cut the pivot {at}");
        refused(&t, &s, json!({ "op": op, "at": line, "count": 2 }), &cut).await;
    }
}

#[tokio::test]
async fn cells_of_a_pivot_are_not_moved_or_filled_from() {
    let (t, s) = placed(vec![]).await;
    t.set(&t.f.owner_tok, "s1", Some(&s), json!([[0, 0, "7"]]))
        .await;
    let s1 = |r: Value| json!({ "tab": "s1", "range": r });
    // Whole, inside, and a range half inside.
    for src in [range(1, 1, 4, 2), range(3, 2, 3, 2), range(0, 0, 2, 1)] {
        let op = json!({ "op": "move", "src": s1(src), "dst": { "r": 20, "c": 20 } });
        refused(
            &t,
            &s,
            op,
            "Cells of the pivot \"Pivot p1\" (B2:C5) cannot be moved.",
        )
        .await;
    }
    let op = json!({ "op": "fill", "src": range(4, 2, 4, 2), "dst": range(4, 2, 8, 2), "series": false });
    refused(
        &t,
        &s,
        op,
        "Cells of the pivot \"Pivot p1\" (B2:C5) cannot be filled from.",
    )
    .await;
    // From another sheet too.
    let doc = stored(&t).await;
    let op = json!([{ "op": "move", "src": s1(range(2, 1, 2, 1)), "dst": { "r": 0, "c": 0 } }]);
    let r = t.ops(&t.f.owner_tok, "s2", None, op).await;
    assert_eq!(
        (r.0, &r.1["details"]["object"]),
        (StatusCode::CONFLICT, &json!("Pivot p1"))
    );
    assert_eq!(stored(&t).await, doc);
}

#[tokio::test]
async fn edits_beside_a_pivot_are_undone_byte_for_byte() {
    let (t, s) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    let cells = json!([
        [0, 0, "7"],
        [0, 5, "=C3*10"],
        [0, 6, "=SUM(C3:C4)"],
        [6, 1, "under"]
    ]);
    t.set(&tok, "s1", Some(&s), cells).await;
    let p = |v: &Value| header(&v["headers"], "p1").clone();
    let foot = |v: &Value| v["headers"][0]["footprint"].clone();

    // Clear over it: typed cells go, the pivot stays.
    let op = json!([{ "op": "clear", "range": range(0, 0, 9, 9), "what": "all" }]);
    let v = there_and_back(&t, &s, op).await;
    assert_eq!(
        (&p(&v)["state"], foot(&v)),
        (&json!("ok"), range(1, 1, 4, 2))
    );
    let v = t.read(&tok, "s1", Some(&s)).await;
    assert_eq!(
        (at(&v["cells"], 2, 2), at(&v["cells"], 0, 5)),
        (json!("1"), json!("10"))
    );

    // Lines above, left and just past it: it moves as one, formulas follow.
    for (op, line, to) in [
        ("insert_rows", 0, range(3, 1, 6, 2)),
        ("insert_rows", 1, range(3, 1, 6, 2)),
        ("insert_cols", 1, range(1, 3, 4, 4)),
        ("insert_rows", 5, range(1, 1, 4, 2)),
        ("delete_rows", 5, range(1, 1, 4, 2)),
    ] {
        let v = there_and_back(&t, &s, json!([{ "op": op, "at": line, "count": 2 }])).await;
        assert_eq!(
            (&p(&v)["state"], foot(&v)),
            (&json!("ok"), to),
            "{op} {line}"
        );
    }
    let v = t
        .ops(
            &tok,
            "s1",
            Some(&s),
            json!([{ "op": "insert_rows", "at": 1, "count": 1 }]),
        )
        .await
        .ok();
    let back = v["inverse"].clone();
    let v = t.read(&tok, "s1", Some(&s)).await;
    let cell = v["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["r"] == 0 && x["c"] == 5)
        .unwrap();
    assert_eq!(
        (&cell["i"], &cell["v"]["v"]),
        (&json!("=C4*10"), &json!("10"))
    );
    t.ops(&tok, "s1", Some(&s), back).await.ok();

    // Its own old place does not stop it; a filled cell does.
    let to =
        |r: u32, c: u32| json!({ "op": "object_move", "id": "p1", "anchor": { "r": r, "c": c } });
    let v = there_and_back(&t, &s, json!([to(2, 2)])).await;
    assert_eq!(
        (&p(&v)["state"], foot(&v)),
        (&json!("ok"), range(2, 2, 5, 3))
    );
    let r = t.ops(&tok, "s1", Some(&s), json!([to(4, 1)])).await;
    assert_eq!(r.0, StatusCode::CONFLICT, "{}", r.1);
    assert_eq!(
        r.1["details"]["reason"],
        "That would cover filled cells in B5:C8. Clear them or pick another place."
    );
    let r = t.ops(&tok, "s1", Some(&s), json!([to(99_998, 1)])).await;
    assert_eq!(
        (r.0, &r.1["code"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_op"))
    );
}

#[tokio::test]
async fn a_changed_pivot_is_pending_and_undo_brings_the_old_one_back() {
    let (t, s) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    let mut p = pivot("p1", 1, 1);
    p["viz"]["filters"] = json!([{ "column": "region", "op": "eq", "values": ["a"] }]);
    let before = stored(&t).await;
    let v = t
        .ops(
            &tok,
            "s1",
            Some(&s),
            json!([{ "op": "object_update", "object": p }]),
        )
        .await
        .ok();
    assert_eq!(header(&v["headers"], "p1")["state"], "pending");
    assert_eq!(v["pivots_pending"], true);
    let v = t.ops(&tok, "s1", Some(&s), v["inverse"].clone()).await.ok();
    assert_eq!(stored(&t).await, before);
    let asked = t.e.pivots_of(t.f.owner);
    let h = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&h["objects"], "p1")["state"], "ok", "{v}");
    assert_eq!(t.e.pivots_of(t.f.owner), asked, "from the cache");
    // Changed and typed under within one request: the old size says nothing of the new pivot.
    let before = stored(&t).await;
    let mut other = p.clone();
    other["viz"]["filters"][0]["values"] = json!(["b"]);
    let both = json!([{ "op": "object_update", "object": other },
                      { "op": "set", "r": 4, "c": 2, "input": "mine" }]);
    let v = t.ops(&tok, "s1", Some(&s), both).await.ok();
    t.ops(&tok, "s1", Some(&s), v["inverse"].clone()).await.ok();
    assert_eq!(stored(&t).await, before);
    // Deleted and brought back.
    there_and_back(&t, &s, json!([{ "op": "object_delete", "id": "p1" }])).await;
}

fn pastes(events: &[AuditEvent]) -> Vec<Value> {
    let one = |e: &AuditEvent| match e {
        AuditEvent::Mutation { action, detail, .. } if action == "sheet.paste" => {
            let mut detail = detail.clone();
            detail.as_object_mut().unwrap().remove("version");
            Some(detail)
        }
        _ => None,
    };
    events.iter().filter_map(one).collect()
}

#[tokio::test]
async fn copying_from_a_pivot_pastes_values_and_is_a_data_paste() {
    let (t, s) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.sees(t.f.owner, &[("=1+1", 4), ("b", 5)]);
    t.pass(Duration::from_secs(61));
    let s = {
        let _ = s;
        run_all(&t, &tok, "s1").await
    };
    t.set(&tok, "s1", Some(&s), json!([[2, 3, "=C3*2"]])).await;
    let copy = |mode: &str, src: Value, r: u32| json!([{ "op": "copy", "mode": mode, "src": { "tab": "s1", "range": src }, "dst": range(r, 10, r, 10) }]);
    for mode in ["all", "values", "formulas"] {
        t.f.drain_audit().await;
        let v = there_and_back(&t, &s, copy(mode, range(2, 1, 4, 3), 20)).await;
        let c = &v["changed"];
        let got = [
            at(c, 20, 10),
            at(c, 20, 11),
            at(c, 21, 10),
            at(c, 21, 11),
            at(c, 22, 11),
        ];
        assert_eq!(
            got,
            ["=1+1", "4", "b", "5", "9"].map(|x| json!(x)),
            "{mode}: {c}"
        );
        // The typed formula beside it is copied by the mode.
        let d = c
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["r"] == 20 && x["c"] == 12)
            .unwrap();
        assert_eq!(
            d["i"],
            if mode == "values" { "8" } else { "=L21*2" },
            "{mode}"
        );
        assert_eq!(d["v"]["v"], "8", "{mode}");
        let seen = pastes(&t.f.drain_audit().await);
        assert_eq!(
            seen[0],
            json!({ "tab": "s1", "from_data_tab": "p1", "cells": if mode == "values" { 7 } else { 6 } }),
            "{mode}: the value of the formula beside it is its data too"
        );
    }
    // Onto another sheet, repeated.
    let two = json!([{ "op": "copy", "mode": "all", "src": { "tab": "s1", "range": range(2, 2, 2, 2) }, "dst": range(0, 0, 1, 1) }]);
    let v = t.ops(&tok, "s2", None, two).await.ok();
    assert_eq!(
        (at(&v["changed"], 0, 0), at(&v["changed"], 1, 1)),
        (json!("4"), json!("4"))
    );
    assert_eq!(pastes(&t.f.drain_audit().await)[0]["cells"], 4);
    // Formats only: nothing of the data goes along, so it is no data paste.
    t.set(&tok, "s1", Some(&s), json!([[30, 10, "keep"]])).await;
    t.f.drain_audit().await;
    let bold = json!([{ "op": "format", "range": range(30, 10, 30, 10), "style": { "b": true } }]);
    t.ops(&tok, "s1", Some(&s), bold).await.ok();
    t.ops(&tok, "s1", Some(&s), copy("formats", range(2, 2, 2, 2), 30))
        .await
        .ok();
    let v = t.read(&tok, "s1", Some(&s)).await;
    assert_eq!(at(&v["cells"], 30, 10), "keep");
    assert!(pastes(&t.f.drain_audit().await).is_empty());

    // The workspace forbids data pastes: refused by its index, nothing stored.
    let ws = "UPDATE workspaces SET settings = jsonb_set(settings, '{sheets}', \
              '{\"paste_from_data\": \"block\"}'::jsonb) \
              WHERE id = (SELECT workspace_id FROM query.databases WHERE id = $1)";
    let set = sqlx::query(ws)
        .bind(t.f.database)
        .execute(&t.f.db.pool)
        .await
        .unwrap();
    assert_eq!(set.rows_affected(), 1);
    let doc = stored(&t).await;
    for mode in ["all", "values", "formulas"] {
        let mut ops = copy(mode, range(2, 2, 2, 3), 40);
        ops.as_array_mut()
            .unwrap()
            .insert(0, json!({ "op": "set", "r": 50, "c": 0, "input": "x" }));
        let r = t.ops(&tok, "s1", Some(&s), ops).await;
        assert_eq!(
            (r.0, &r.1["code"]),
            (StatusCode::FORBIDDEN, &json!("paste_blocked")),
            "{}",
            r.1
        );
        assert_eq!(r.1["details"]["index"], 1);
    }
    assert_eq!(stored(&t).await, doc);
    // A formula over the pivot, or over such a formula, as values: the same data.
    let cells = json!([[0, 6, "=C3"], [0, 7, "=G1+1"], [0, 8, "=1+1"]]);
    t.set(&tok, "s1", Some(&s), cells).await;
    let values = |c: u32| {
        json!([{ "op": "copy", "mode": "values", "src": { "tab": "s1", "range": range(0, c, 0, c) },
                 "dst": range(41, 10, 41, 10) }])
    };
    for c in [6, 7] {
        let r = t.ops(&tok, "s1", Some(&s), values(c)).await;
        assert_eq!(r.0, StatusCode::FORBIDDEN, "column {c}: {}", r.1);
        assert_eq!(r.1["code"], "paste_blocked");
    }
    t.ops(&tok, "s1", Some(&s), values(8)).await.ok();
    // Beside the pivot it is an ordinary copy.
    t.ops(&tok, "s1", Some(&s), copy("all", range(2, 3, 2, 3), 40))
        .await
        .ok();
}

#[tokio::test]
async fn a_pivot_without_values_yet_is_not_copied_as_blanks() {
    let (t, s) = placed(vec![]).await;
    t.pass(Duration::from_secs(61));
    *t.e.delay.lock().unwrap() = Duration::from_secs(5);
    let copy = json!({ "op": "copy", "mode": "values", "src": { "tab": "s1", "range": range(2, 2, 3, 2) }, "dst": range(20, 0, 20, 0) });
    refused(&t, &s, copy, "The pivot \"Pivot p1\" has no values yet").await;
}

/// A copy pastes what its source holds when its turn comes, not what stood there before the ops
/// ahead of it in the same request.
#[tokio::test]
async fn a_copy_after_the_pivot_moved_pastes_its_values() {
    let copy = |src: Value, mode: &str| json!({ "op": "copy", "mode": mode, "src": { "tab": "s1", "range": src }, "dst": range(20, 5, 20, 5) });
    let to =
        |r: u32, c: u32| json!({ "op": "object_move", "id": "p1", "anchor": { "r": r, "c": c } });
    let away =
        json!({ "op": "object_move", "id": "p1", "anchor": { "r": 3, "c": 3 }, "to_tab": "s2" });
    for mode in ["all", "values"] {
        // B2:C5 with north 1, south 2; each case leaves "south", 2 at `src`.
        for (first, tab, r, c) in [
            (
                json!({ "op": "insert_rows", "at": 0, "count": 2 }),
                "s1",
                5,
                1,
            ),
            (
                json!({ "op": "insert_cols", "at": 0, "count": 1 }),
                "s1",
                3,
                2,
            ),
            (to(10, 1), "s1", 12, 1),
            (to(2, 1), "s1", 4, 1),
            (away.clone(), "s2", 5, 3),
        ] {
            let (t, s) = placed(vec![]).await;
            let mut op = copy(range(r, c, r, c + 1), mode);
            op["src"]["tab"] = json!(tab);
            let v = there_and_back(&t, &s, json!([first, op])).await;
            let got = (at(&v["changed"], 20, 5), at(&v["changed"], 20, 6));
            assert_eq!(got, (json!("south"), json!("2")), "{mode} after {first}");
        }
        // It is gone, and its cell holds something else.
        let (t, s) = placed(vec![]).await;
        let ops = json!([
            { "op": "object_delete", "id": "p1" },
            { "op": "set", "r": 3, "c": 1, "input": "typed" },
            copy(range(3, 1, 3, 2), mode)
        ]);
        let v = there_and_back(&t, &s, ops).await;
        assert_eq!(at(&v["changed"], 20, 5), "typed");
        assert_eq!(at(&v["changed"], 20, 6), Value::Null);
        // It is another pivot now: nobody has its values yet.
        let mut other = pivot("p1", 1, 1);
        other["viz"] = viz("cols");
        let ops =
            json!([{ "op": "object_update", "object": other }, copy(range(1, 1, 1, 1), mode)]);
        let doc = stored(&t).await;
        let r = t.ops(&t.f.owner_tok, "s1", Some(&s), ops).await;
        assert_eq!(r.0, StatusCode::CONFLICT, "{}", r.1);
        let why = r.1["error"].as_str().unwrap();
        assert!(why.contains("has no values yet"), "{why}");
        assert_eq!(stored(&t).await, doc);
    }
    // One without room is copied as the error it shows; moved to where it fits, it has no values
    // until the request is done.
    let (t, _) = placed(vec![]).await;
    let cell = json!([{ "op": "set", "r": 4, "c": 2, "input": "mine" }]);
    t.ops_unseen("s1", cell).await;
    t.pass(Duration::from_secs(61));
    let s = run_all(&t, &t.f.owner_tok, "s1").await;
    let ops = json!([to(10, 1), copy(range(11, 1, 11, 2), "all")]);
    let doc = stored(&t).await;
    let r = t.ops(&t.f.owner_tok, "s1", Some(&s), ops).await;
    assert_eq!(r.0, StatusCode::CONFLICT, "{}", r.1);
    assert!(r.1["error"].as_str().unwrap().contains("has no values yet"));
    assert_eq!(stored(&t).await, doc);
    let ops = json!([copy(range(1, 1, 1, 1), "all")]);
    let v = t.ops(&t.f.owner_tok, "s1", Some(&s), ops).await.ok();
    assert_eq!(at(&v["changed"], 20, 5), "#SPILL!");
}

#[tokio::test]
async fn an_expired_model_still_knows_its_pivots_size() {
    let (t, s) = placed(vec![]).await;
    t.pass(Duration::from_secs(120));
    // The engine is slow: the edit is decided before a new result can be there.
    *t.e.delay.lock().unwrap() = Duration::from_secs(5);
    let set = json!({ "op": "set", "r": 4, "c": 2, "input": "mine" });
    refused(&t, &s, set.clone(), "(B2:C5)").await;
    // Another server, or an editor who never saw it: accepted, nothing is lost, and it is blocked.
    let v = t.ops(&t.f.editor_tok, "s1", None, json!([set])).await.ok();
    assert_eq!(header(&v["headers"], "p1")["state"], "pending");
    *t.e.delay.lock().unwrap() = Duration::ZERO;
    let (_, s) = t.open(&t.f.editor_tok, "s1").await;
    let v = t.run(&t.f.editor_tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    assert_eq!(p["state"], "blocked", "{p}");
    assert_eq!(at(&v["sheet"]["cells"], 4, 2), "mine");
}

#[tokio::test]
async fn the_size_that_counts_is_the_editors_own() {
    let t = T::new(vec![pivot("p1", 1, 1)], vec![]).await;
    t.sees(t.f.editor, &[("a", 1), ("b", 2), ("c", 3), ("d", 4)]);
    t.sees(t.f.owner, &[("a", 1)]);
    let mine = run_all(&t, &t.f.owner_tok, "s1").await;
    let theirs = run_all(&t, &t.f.editor_tok, "s1").await;
    // The owner's ends at row 4, the editor's at row 7.
    let set = |r: u32| json!([{ "op": "set", "r": r, "c": 1, "input": "x" }]);
    let r = t.ops(&t.f.editor_tok, "s1", Some(&theirs), set(5)).await;
    assert_eq!(r.0, StatusCode::CONFLICT);
    assert!(
        r.1["error"].as_str().unwrap().contains("(B2:C7)"),
        "{}",
        r.1
    );
    let r = t.ops(&t.f.owner_tok, "s1", Some(&mine), set(3)).await;
    assert!(
        r.1["error"].as_str().unwrap().contains("(B2:C4)"),
        "{}",
        r.1
    );
    t.ops(&t.f.owner_tok, "s1", Some(&mine), set(5)).await.ok();
    let (v, _) = t.open(&t.f.editor_tok, "s1").await;
    assert_eq!(header(&v["objects"], "p1")["state"], "blocked");
    assert_eq!(at(&v["sheet"]["cells"], 5, 1), "x");
}

#[tokio::test]
async fn undo_into_a_grown_pivot() {
    let (t, s) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.set(&tok, "s1", Some(&s), json!([[5, 1, "note"]])).await;
    let clear = json!([{ "op": "clear", "range": range(5, 1, 5, 1), "what": "contents" }]);
    let v = t.ops(&tok, "s1", Some(&s), clear).await.ok();
    t.sees(t.f.owner, &[("a", 1), ("b", 2), ("c", 3)]);
    t.pass(Duration::from_secs(61));
    let s = run_all(&t, &tok, "s1").await;
    let (doc, rev) = (stored(&t).await, t.rev().await);
    let undo = t.ops(&tok, "s1", Some(&s), v["inverse"].clone()).await;
    assert_eq!(
        (undo.0, &undo.1["details"]["object"]),
        (StatusCode::CONFLICT, &json!("Pivot p1"))
    );
    assert_eq!((stored(&t).await, t.rev().await), (doc, rev));
    // The same undo works once there is room again.
    t.sees(t.f.owner, &[("a", 1)]);
    t.pass(Duration::from_secs(61));
    let s = run_all(&t, &tok, "s1").await;
    let v = t.ops(&tok, "s1", Some(&s), v["inverse"].clone()).await.ok();
    assert_eq!(at(&v["changed"], 5, 1), "note");
}

/// A pivot without room is moved or deleted, as its message says, and that is undone: it comes back
/// as it was, without room.
#[tokio::test]
async fn undo_puts_a_blocked_pivot_back() {
    let to = json!({ "op": "object_move", "id": "p1", "anchor": { "r": 10, "c": 6 } });
    let away =
        json!({ "op": "object_move", "id": "p1", "anchor": { "r": 1, "c": 1 }, "to_tab": "s2" });
    let gone = json!({ "op": "object_delete", "id": "p1" });
    let near = pivot("p0", 1, 6);
    let set = |r: u32, c: u32| json!([{ "op": "set", "r": r, "c": c, "input": "mine" }]);
    // Under a typed cell; and under an earlier pivot that grew over its anchor.
    for over in [false, true] {
        for op in [&to, &away, &gone] {
            let t = match over {
                false => T::new(vec![near.clone(), pivot("p1", 1, 1)], vec![]).await,
                true => T::new(vec![pivot("p0", 1, 1), pivot("p1", 6, 1)], vec![]).await,
            };
            let tok = t.f.owner_tok.clone();
            run_all(&t, &tok, "s1").await;
            if over {
                let six = ["a", "b", "c", "d", "e", "f"].map(|x| (x, 1));
                t.sees(t.f.owner, &six);
            } else {
                t.ops_unseen("s1", set(4, 2)).await;
            }
            t.pass(Duration::from_secs(61));
            let (_, s) = t.open(&tok, "s1").await;
            let v = t.run(&tok, "s1", &s, &[]).await.ok();
            assert_eq!(header(&v["objects"], "p1")["state"], "blocked");
            let v = there_and_back(&t, &s, json!([op])).await;
            let back = &v["inverse"].as_array().unwrap()[0];
            assert_eq!(back["blocked"], true, "{back}");
            let (v, _) = t.open(&tok, "s1").await;
            assert_eq!(header(&v["objects"], "p1")["state"], "blocked", "{op}");
        }
    }
    // The cell at its anchor must be free all the same.
    let (t, s) = placed(vec![]).await;
    t.ops(&t.f.owner_tok, "s1", Some(&s), json!([to]))
        .await
        .ok();
    t.ops(&t.f.owner_tok, "s1", Some(&s), set(1, 1)).await.ok();
    let back =
        json!([{ "op": "object_move", "id": "p1", "anchor": { "r": 1, "c": 1 }, "blocked": true }]);
    let r = t.ops(&t.f.owner_tok, "s1", Some(&s), back).await;
    assert_eq!(r.0, StatusCode::CONFLICT, "{}", r.1);
}

/// The size a viewer saw counts when the pivot is not on the sheet: undo of its delete does not
/// cover what was typed there since. Someone who never saw it brings it back without room.
#[tokio::test]
async fn undo_of_a_delete_remembers_the_editors_own_size() {
    let (t, s) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    let gone = json!([{ "op": "object_delete", "id": "p1" }]);
    let v = t.ops(&tok, "s1", Some(&s), gone).await.ok();
    assert_eq!(v["inverse"][0].get("blocked"), None, "it had room");
    let cell = json!([[4, 2, "mine"]]);
    t.set(&tok, "s1", Some(&s), cell).await;
    let undo = v["inverse"].clone();
    let r = t.ops(&tok, "s1", Some(&s), undo.clone()).await;
    assert_eq!(r.0, StatusCode::CONFLICT, "{}", r.1);
    assert!(r.1["error"].as_str().unwrap().contains("B2:C5"), "{}", r.1);
    // The editor never saw it: not the owner's size, and not that there is one.
    t.ops(&t.f.editor_tok, "s1", None, undo).await.ok();
    let (_, s) = t.open(&t.f.editor_tok, "s1").await;
    let v = t.run(&t.f.editor_tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "blocked");
}

#[tokio::test]
async fn collapse_stores_no_label() {
    let t = T::new(vec![two_level_pivot("p1", 1, 1)], vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.sees(
        t.f.owner,
        &[("Zürich-9f3/x", 1), ("Zürich-9f3/y", 2), ("other/z", 4)],
    );
    t.sees(t.f.editor, &[("other/z", 4), ("other/w", 5)]);
    let s = run_all(&t, &tok, "s1").await;
    let theirs = run_all(&t, &t.f.editor_tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    // Header; other: z, total; Zürich: x, y, total; grand total.
    assert_eq!(extent_of(p), (7, 3), "{p}");
    let toggle = json!({ "r": 3, "c": 0, "collapsed": false });
    assert!(p["toggles"].as_array().unwrap().contains(&toggle), "{p}");
    let before = stored(&t).await;
    t.f.drain_audit().await;
    let asked = t.e.pivots_of(t.f.owner);

    let op = json!([{ "op": "pivot_toggle", "id": "p1", "at": { "r": 3, "c": 0 } }]);
    let v = t.ops(&tok, "s1", Some(&s), op.clone()).await.ok();
    let p = header(&v["headers"], "p1");
    assert_eq!(
        (&p["state"], extent_of(p)),
        (&json!("ok"), (5, 3)),
        "at once: {p}"
    );
    assert_eq!(at(&v["changed"], 4, 3), "3", "its total: {v}");
    assert_eq!(t.e.pivots_of(t.f.owner), asked, "the engine is not asked");
    let key = v["inverse"][0]["key"].as_str().unwrap().to_string();
    assert!(
        key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()),
        "{key}"
    );
    assert_eq!(
        v["inverse"],
        json!([{ "op": "pivot_toggle", "tab": "s1", "id": "p1", "key": key }])
    );
    assert!(!v["inverse"].to_string().contains("rich"));
    let all = everything(&t).await;
    assert!(all.contains(&key));
    assert!(!all.contains("rich-9f3"), "{all}");

    // Someone without that group: a hash in the document, their own output unchanged.
    let e = t.run(&t.f.editor_tok, "s1", &theirs, &[]).await.ok();
    assert!(!e.to_string().contains("rich"));
    assert_eq!(
        extent_of(header(&e["objects"], "p1")),
        (5, 3),
        "header, two, total, grand"
    );
    let (_, doc) =
        t.f.call("GET", &format!("/{}", t.wb), &t.f.editor_tok, None)
            .await;
    assert!(
        doc.to_string().contains(&key) && !doc.to_string().contains("rich"),
        "{doc}"
    );

    // A later open shows it closed; the same group opens it again.
    let (o, _) = t.open(&tok, "s1").await;
    let p = header(&o["objects"], "p1");
    assert_eq!((&p["state"], extent_of(p)), (&json!("ok"), (5, 3)), "{p}");
    let v = t.ops(&tok, "s1", Some(&s), v["inverse"].clone()).await.ok();
    assert_eq!(stored(&t).await, before, "byte for byte");
    assert_eq!(extent_of(header(&v["headers"], "p1")), (7, 3));

    for (op, why) in [
        (
            json!({ "op": "pivot_toggle", "id": "p1", "at": { "r": 0, "c": 0 } }),
            "no group",
        ),
        (
            json!({ "op": "pivot_toggle", "id": "p1", "key": "Zürich-9f3" }),
            "key",
        ),
        (
            json!({ "op": "pivot_toggle", "id": "nope", "key": key }),
            "No pivot",
        ),
    ] {
        let r = t.ops(&tok, "s1", Some(&s), json!([op])).await;
        assert_eq!(
            (r.0, &r.1["code"]),
            (StatusCode::BAD_REQUEST, &json!("invalid_op")),
            "{}",
            r.1
        );
        assert!(
            r.1["details"]["reason"].as_str().unwrap().contains(why),
            "{}",
            r.1
        );
    }
}

#[tokio::test]
async fn groups_closed_by_label_become_hashes_with_the_next_toggle() {
    let mut p = two_level_pivot("p1", 1, 1);
    p["viz"]["params"]["settings"]["pivot.collapsedRows"] = json!(["[\"north\"]"]);
    let t = T::new(vec![p], vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.sees(
        t.f.owner,
        &[
            ("north/x", 1),
            ("north/y", 2),
            ("south/z", 4),
            ("south/q", 5),
        ],
    );
    let s = run_all(&t, &tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    // Header, north, south: q, z, total, grand total.
    assert_eq!(extent_of(header(&v["objects"], "p1")), (6, 3));
    let op = json!([{ "op": "pivot_toggle", "id": "p1", "at": { "r": 2, "c": 0 } }]);
    let v = t.ops(&tok, "s1", Some(&s), op).await.ok();
    assert_eq!(
        extent_of(header(&v["headers"], "p1")),
        (4, 3),
        "both are closed"
    );
    let doc = stored(&t).await.to_string();
    assert!(
        !doc.contains("collapsedRows") && !doc.contains("north"),
        "{doc}"
    );
    let v = t.ops(&tok, "s1", Some(&s), v["inverse"].clone()).await.ok();
    assert_eq!(
        extent_of(header(&v["headers"], "p1")),
        (6, 3),
        "north stays closed"
    );
}

/// The keys of the closed groups as stored: every editor of the workbook reads them.
async fn closed_keys(t: &T) -> Vec<String> {
    let doc = stored(t).await;
    let viz = &doc["tabs"][0]["objects"][0]["viz"];
    let list = viz["params"]["settings"]["pivot.collapsed"].as_array();
    let list = list.cloned().unwrap_or_default();
    list.iter().map(|k| k.as_str().unwrap().into()).collect()
}

/// A person who may edit the workbook and does not see a group cannot confirm its name: neither by
/// closing guessed labels, nor with a source of their own that holds the name.
#[tokio::test]
async fn a_guessed_group_name_is_not_confirmed() {
    let t = T::new(vec![two_level_pivot("p1", 1, 1)], vec![]).await;
    let (owner, editor) = (t.f.owner_tok.clone(), t.f.editor_tok.clone());
    t.sees(
        t.f.owner,
        &[("Zürich/x", 1), ("Zürich/y", 2), ("other/z", 4)],
    );
    let theirs = [("other/z", 4), ("other/w", 5), ("mine/a", 1), ("mine/b", 1)];
    t.sees(t.f.editor, &theirs);
    let s = run_all(&t, &owner, "s1").await;
    let label = |v: &Value| -> u64 {
        let cells = v["cells"].as_array().unwrap();
        let cell = cells.iter().find(|x| x["v"]["v"] == "Zürich").unwrap();
        cell["r"].as_u64().unwrap() - 1
    };
    let r = label(&t.read(&owner, "s1", Some(&s)).await);
    let op = json!([{ "op": "pivot_toggle", "id": "p1", "at": { "r": r, "c": 0 } }]);
    t.ops(&owner, "s1", Some(&s), op).await.ok();
    let secret = closed_keys(&t).await.pop().expect("closed by key");

    let guess = |names: &[&str]| {
        let mut p = two_level_pivot("p1", 1, 1);
        let paths: Vec<String> = names.iter().map(|n| json!([n]).to_string()).collect();
        p["viz"]["params"]["settings"]["pivot.collapsedRows"] = json!(paths);
        json!([{ "op": "object_update", "object": p }])
    };
    let any = json!([{ "op": "pivot_toggle", "id": "p1", "key": "0000000000000000" }]);
    // In one request, and in two with the result calculated in between.
    let mut both = guess(&["Bern", "Zürich", "mine"]);
    both.as_array_mut().unwrap().push(any[0].clone());
    let e = run_all(&t, &editor, "s1").await;
    t.ops(&editor, "s1", Some(&e), both).await.ok();
    assert_eq!(closed_keys(&t).await, ["0000000000000000"]);
    t.ops(&editor, "s1", Some(&e), guess(&["Bern", "Zürich", "mine"]))
        .await
        .ok();
    let e = run_all(&t, &editor, "s1").await;
    t.ops(&editor, "s1", Some(&e), any.clone()).await.ok();
    let keys = closed_keys(&t).await;
    assert_eq!(
        keys.len(),
        2,
        "the made-up key and the group they see: {keys:?}"
    );
    assert!(!keys.contains(&secret));

    // A source of the editor's own under the same table and pivot, which gives them the name.
    let own =
        json!({ "type": "sql", "database_id": t.f.database, "sql": "SELECT * FROM mine.names" });
    let ops = json!([{ "op": "object_update", "object": table("t1", "Orders", 0, 0, own) }]);
    t.ops(&editor, "data", None, ops).await.ok();
    t.sees(t.f.editor, &[("Zürich/x", 1), ("Zürich/y", 2)]);
    t.pass(Duration::from_secs(61));
    t.ops(&editor, "s1", None, guess(&["Zürich"])).await.ok();
    let e = run_all(&t, &editor, "s1").await;
    t.ops(&editor, "s1", Some(&e), any).await.ok();
    let keys = closed_keys(&t).await;
    assert_eq!(keys.len(), 2, "they see that group now: {keys:?}");
    assert!(!keys.contains(&secret), "it has another key: {keys:?}");
}

/// The style and the shown text of a cell.
fn look<'a>(cells: &'a Value, styles: &'a Value, r: u32, c: u32) -> (&'a Value, &'a Value) {
    let cells = cells.as_array().unwrap();
    let x = cells.iter().find(|x| x["r"] == r && x["c"] == c).unwrap();
    let list = styles.as_array().unwrap();
    let s = list.iter().find(|s| s["id"] == x["s"]);
    (
        s.unwrap_or_else(|| panic!("style {} is not sent", x["s"])),
        &x["f"],
    )
}

#[tokio::test]
async fn part_styles_survive_a_pivot_that_grows() {
    let (t, s) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    let mut p = pivot("p1", 1, 1);
    p["styles"] = json!([
        { "part": "values", "metric": "sum:amount", "style": { "b": true, "num_fmt": "#,##0.00" } },
        { "part": "values", "metric": null, "style": { "i": true, "b": false } },
        { "part": "header", "metric": null, "style": { "fill": "#FFEEDD" } },
        { "part": "grand_total", "metric": null, "style": { "u": true } },
    ]);
    let v = there_and_back(&t, &s, json!([{ "op": "object_update", "object": p }])).await;
    // At once, in the reply: only looks changed, so nothing is asked and every cell is sent.
    assert_eq!(header(&v["headers"], "p1")["state"], "ok");
    let (one, text) = look(&v["changed"], &v["styles"], 2, 2);
    assert_eq!(
        (&one["b"], &one["i"], text),
        (&json!(true), &json!(true), &json!("1.00"))
    );
    let v = t
        .ops(
            &tok,
            "s1",
            Some(&s),
            json!([{ "op": "object_update", "object": p }]),
        )
        .await
        .ok();
    assert_eq!(
        v["inverse"][0]["object"].get("styles"),
        None,
        "the old list"
    );

    // A look alone, no value and no text: sent as well.
    let mut plain = pivot("p1", 1, 1);
    plain["styles"] = json!([{ "part": "row_labels", "style": { "fill": "#ffeedd" } }]);
    let ops = json!([{ "op": "object_update", "object": plain }]);
    let v = there_and_back(&t, &s, ops).await;
    assert_eq!(look(&v["changed"], &v["styles"], 2, 1).0["fill"], "#ffeedd");

    // Twice the regions, larger numbers.
    t.sees(t.f.owner, &[("a", 1234), ("b", 2), ("c", 3), ("d", 4)]);
    t.pass(Duration::from_secs(61));
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let (cells, styles) = (&v["sheet"]["cells"], &v["sheet"]["styles"]);
    for (r, text) in [(2, "1,234.00"), (3, "2.00"), (4, "3.00"), (5, "4.00")] {
        let (one, shown) = look(cells, styles, r, 2);
        assert_eq!((&one["b"], shown), (&json!(true), &json!(text)), "row {r}");
    }
    let (label, _) = look(cells, styles, 2, 1);
    assert_eq!((&label["b"], &label["i"]), (&json!(false), &json!(false)));
    assert_eq!(look(cells, styles, 1, 2).0["fill"], "#ffeedd");
    // A total shows the format of its field, not the rest of its look.
    let (total, shown) = look(cells, styles, 6, 2);
    assert_eq!(
        (&total["u"], &total["b"], shown),
        (&json!(true), &json!(false), &json!("1,243.00"))
    );
    // Values stay exact, and formulas read numbers.
    assert_eq!(at(cells, 2, 2), "1234");
    let v = t.set(&tok, "s1", Some(&s), json!([[0, 0, "=C3+1"]])).await;
    assert_eq!(at(&v["changed"], 0, 0), "1235");
    // Nothing of it is in the stored cells.
    assert!(!everything(&t).await.contains("1,234"));
}

#[tokio::test]
async fn shares_are_percents() {
    let mut p = pivot("p1", 0, 0);
    p["viz"]["params"]["settings"]["pivot.showValuesAs"] = json!({ "sum:amount": "pct_total" });
    let t = T::new(vec![p.clone()], vec![]).await;
    t.sees(t.f.owner, &[("a", 1), ("b", 2)]);
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let v = t.run(&t.f.owner_tok, "s1", &s, &[]).await.ok();
    let (cells, styles) = (&v["sheet"]["cells"], &v["sheet"]["styles"]);
    assert_eq!(look(cells, styles, 1, 1).1, "33.3%");
    p["styles"] = json!([{ "part": "values", "style": { "num_fmt": "0%" } }]);
    let ops = json!([{ "op": "object_update", "object": p }]);
    let v = t.ops(&t.f.owner_tok, "s1", Some(&s), ops).await.ok();
    assert_eq!(look(&v["changed"], &v["styles"], 1, 1).1, "33%");
    assert_eq!(look(&v["changed"], &v["styles"], 3, 1).1, "100%");
}

#[tokio::test]
async fn sheets_with_quotes_hidden_rows_and_deleted_sheets() {
    let t = T::new(vec![], vec![pivot("p9", 1, 1)]).await;
    let tok = t.f.owner_tok.clone();
    let mut doc = stored(&t).await;
    doc["tabs"][1]["name"] = json!("It's 2");
    let put = |doc: Value| {
        let t = &t;
        async move {
            let rev = t.rev().await.to_string();
            let body = json!({ "name": "wb", "doc": doc });
            let h = [("If-Match", rev.as_str())];
            let (s, _, v) =
                t.f.call_with("PUT", &format!("/{}", t.wb), &t.f.owner_tok, &h, Some(body))
                    .await;
            assert_eq!(s, StatusCode::OK, "{v}");
        }
    };
    put(doc).await;
    let s2 = run_all(&t, &tok, "s2").await;
    let hide = json!([{ "op": "resize", "rows": { "2": 0, "4": 0 } }]);
    t.ops(&tok, "s2", Some(&s2), hide).await.ok();
    let v = t
        .set(
            &tok,
            "s1",
            None,
            json!([[0, 0, "='It''s 2'!C3*10"], [1, 0, "=SUM('It''s 2'!C3:C4)"]]),
        )
        .await;
    assert_eq!(
        (at(&v["changed"], 0, 0), at(&v["changed"], 1, 0)),
        (json!("10"), json!("3"))
    );
    // A hidden row of it is as closed as any other.
    let r = t
        .ops(
            &tok,
            "s2",
            None,
            json!([{ "op": "set", "r": 4, "c": 1, "input": "x" }]),
        )
        .await;
    assert_eq!(
        (r.0, &r.1["details"]["object"]),
        (StatusCode::CONFLICT, &json!("Pivot p9"))
    );
    let mv = json!([{ "op": "insert_rows", "at": 0, "count": 1 }]);
    t.ops(&tok, "s2", None, mv).await.ok();
    let (v, _) = t.open(&tok, "s1").await;
    let a1 = |v: &Value| v["sheet"]["cells"][0].clone();
    assert_eq!(
        (&a1(&v)["i"], &a1(&v)["v"]["v"]),
        (&json!("='It''s 2'!C4*10"), &json!("10"))
    );
    let mut doc = stored(&t).await;
    doc["tabs"].as_array_mut().unwrap().remove(1);
    put(doc).await;
    let (v, _) = t.open(&tok, "s1").await;
    assert_eq!(a1(&v)["v"]["v"], "#REF!", "{v}");
    assert!(v.get("pivots_pending").is_none());
}

#[tokio::test]
async fn an_edit_does_not_describe_the_sheets_tables_again() {
    let (t, _) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    let near = table("t2", "Near", 20, 0, t.f.table_source("orders"));
    let add = json!([{ "op": "object_insert", "object": near }]);
    t.ops(&tok, "s1", None, add).await.ok();
    let s = run_all(&t, &tok, "s1").await;
    let asked = || t.e.log.lock().unwrap().len();
    let edit = |tok: String, s: String| {
        let t = &t;
        async move {
            let v = t.set(&tok, "s1", Some(&s), json!([[10, 0, "1"]])).await;
            let list = v["headers"].as_array().unwrap().clone();
            list.into_iter().find(|h| h["id"] == "t2").unwrap()
        }
    };
    let before = asked();
    for _ in 0..3 {
        let h = edit(tok.clone(), s.clone()).await;
        assert_eq!(h["columns"].as_array().unwrap().len(), 3, "{h}");
    }
    assert_eq!(asked(), before, "nothing new is asked");
    // Someone else is described for themselves.
    let theirs = run_all(&t, &t.f.editor_tok, "s1").await;
    t.e.forbidden.lock().unwrap().insert(t.f.owner);
    let h = edit(t.f.editor_tok.clone(), theirs).await;
    assert_eq!(h["columns"].as_array().unwrap().len(), 3);
    // Opening asks, whatever is kept, and what it learns ends what was kept.
    let (v, fresh) = t.open(&tok, "s1").await;
    let h = v["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "t2")
        .unwrap();
    assert_eq!(
        (&h["error"], &h["columns"]),
        (&json!("source_forbidden"), &json!([]))
    );
    for s in [fresh, s] {
        let h = edit(tok.clone(), s).await;
        assert_eq!(h["error"], "source_forbidden");
    }
    // The editor may read it, the owner may not, on one snapshot: whoever asked last, each is
    // told their own.
    let mine = run_all(&t, &tok, "s1").await;
    let (_, theirs) = t.open(&t.f.editor_tok, "s1").await;
    for (who, s, want) in [
        (&tok, mine, json!("source_forbidden")),
        (&t.f.editor_tok, theirs, Value::Null),
    ] {
        assert_eq!(edit(who.clone(), s).await["error"], want);
    }
}

/// The columns of a table are kept for a minute, what is masked is not: an edit reads it again.
#[tokio::test]
async fn an_edit_reads_the_masks_of_a_kept_table_again() {
    let (t, _) = placed(vec![]).await;
    let (owner, editor) = (t.f.owner, t.f.editor);
    let (db, slug, database) = (&t.f.db, &t.f.slug, t.f.database);
    let catalog = mask_common::mask_column(db, slug, database, "region", editor, owner).await;
    let mut source = t.f.table_source("orders");
    source["catalog"] = json!(catalog);
    let near = table("t2", "Near", 20, 0, source);
    let add = json!([{ "op": "object_insert", "object": near }]);
    t.ops(&t.f.owner_tok, "s1", None, add).await.ok();
    let tok = t.f.editor_tok.clone();
    let s = run_all(&t, &tok, "s1").await;
    let edit = |n: &'static str| {
        let (t, tok, s) = (&t, &tok, &s);
        async move {
            let before = t.e.log.lock().unwrap().len();
            let v = t.set(tok, "s1", Some(s), json!([[10, 0, n]])).await;
            assert_eq!(
                t.e.log.lock().unwrap().len(),
                before,
                "the engine is not asked"
            );
            let columns = header_of(&v, "t2")["columns"].as_array().unwrap().clone();
            let region = columns.into_iter().find(|c| c["id"] == "region");
            region.unwrap()["masked"].clone()
        }
    };
    assert_eq!(edit("1").await, true);
    let undelegate = "UPDATE query.databases SET delegated = false WHERE id = $1";
    let done = sqlx::query(undelegate)
        .bind(database)
        .execute(&db.pool)
        .await;
    assert_eq!(done.unwrap().rows_affected(), 1);
    assert_eq!(edit("2").await, Value::Null, "nobody can tell any more");
}

#[tokio::test]
async fn a_kept_table_description_ends_after_60_seconds() {
    let (t, _) = placed(vec![]).await;
    let tok = t.f.owner_tok.clone();
    let near = table("t2", "Near", 20, 0, t.f.table_source("orders"));
    let add = json!([{ "op": "object_insert", "object": near }]);
    t.ops(&tok, "s1", None, add).await.ok();
    let s = run_all(&t, &tok, "s1").await;
    t.pass(Duration::from_secs(40));
    let error = |v: &Value| header_of(v, "t2")["error"].clone();
    t.e.forbidden.lock().unwrap().insert(t.f.owner);
    let v = t.set(&tok, "s1", Some(&s), json!([[10, 0, "1"]])).await;
    assert_eq!(error(&v), Value::Null, "40 s old");
    // Reading it did not make it younger.
    t.pass(Duration::from_secs(21));
    let v = t.set(&tok, "s1", Some(&s), json!([[10, 0, "2"]])).await;
    assert_eq!(error(&v), "source_forbidden", "61 s old");
}

fn header_of<'a>(v: &'a Value, id: &str) -> &'a Value {
    let list = v["headers"].as_array().unwrap();
    list.iter().find(|h| h["id"] == id).unwrap()
}

/// A row field is headed by the name the source's table gives the column, not by its id.
#[tokio::test]
async fn a_pivot_heads_its_row_field_with_the_columns_name() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.owner_tok.clone();
    let mut doc = stored(&t).await;
    doc["tabs"][2]["objects"][0]["columns"] =
        json!([{ "id": "region", "label": "Sales region", "width": 120 }]);
    let rev = t.rev().await.to_string();
    let body = json!({ "name": "wb", "doc": doc });
    let h = [("If-Match", rev.as_str())];
    let (s, _, v) =
        t.f.call_with("PUT", &format!("/{}", t.wb), &tok, &h, Some(body))
            .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let session = run_all(&t, &tok, "s1").await;
    let v = t.read(&tok, "s1", Some(&session)).await;
    assert_eq!(at(&v["cells"], 0, 0), "Sales region", "{v}");
}
