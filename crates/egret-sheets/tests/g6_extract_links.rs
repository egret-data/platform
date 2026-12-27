//! G6 T6: linked extracts through the real routes (plan
//! 2026-12-25-r5-sheets-g6-extract-functions-plan.md). DB-gated on `egret_test`.

mod g6_common;

use g6_common::*;
use serde_json::{json, Value};

/// Extract `c` with a link; answers with the link.
async fn linked(f: &F, c: &Case, tok: &str) -> Value {
    let session = f.session(c, tok).await;
    let p = f.preview(c, &session, tok).await.ok();
    let mut op = f.accepted(c, &session, &p);
    op["link"] = json!(true);
    let r = f.ops(c.wb, c.tab, tok, json!([op])).await.ok();
    let all = r["extracts"].as_array().unwrap();
    let at = json!({ "r0": c.at.0, "c0": c.at.1 });
    let link = all
        .iter()
        .find(|l| l["range"]["r0"] == at["r0"] && l["range"]["c0"] == at["c0"]);
    link.expect("the new link").clone()
}

fn preview_body(link: &Value, session: &Value) -> Value {
    json!({ "object": "", "source_session": session, "mode": "update", "at": null,
            "header": false, "extract_id": link["id"] })
}

async fn preview(f: &F, c: &Case, link: &Value, session: &Value, tok: &str) -> R {
    let path = format!("/{}/tabs/{}/extract/preview", c.wb, c.tab);
    f.call("POST", &path, tok, Some(preview_body(link, session)))
        .await
}

fn update_op(link: &Value, session: &Value, p: &Value) -> Value {
    json!({ "op": "extract_update", "id": link["id"], "source_session": session,
            "review": p["review"], "skip_columns": p["masked"], "accept_unknown": p["unknown"] })
}

/// Open the table, preview the update, accept what it lists, write.
async fn update(f: &F, c: &Case, link: &Value, tok: &str) -> R {
    let session = f.session(c, tok).await;
    let p = preview(f, c, link, &session, tok).await.ok();
    let op = update_op(link, &session, &p);
    f.ops(c.wb, c.tab, tok, json!([op])).await
}

/// The preview and the write are refused alike, nothing changes, no row is read.
async fn refused(f: &F, c: &Case, link: &Value, tok: &str, status: u16, code: &str) {
    let session = f.session(c, &f.a_tok).await;
    let before = f.state(c.wb).await;
    f.audited().await;
    let reads = f.engine.reads().len();
    let p = preview(f, c, link, &session, tok).await;
    p.is(status, code);
    let op = update_op(
        link,
        &session,
        &json!({ "review": "r", "masked": [], "unknown": [] }),
    );
    f.ops(c.wb, c.tab, tok, json!([op])).await.is(status, code);
    assert_eq!(f.state(c.wb).await, before);
    assert_eq!(f.audited().await, vec![]);
    assert_eq!(f.engine.reads().len(), reads);
}

/// The links of sheet `tab` as an open shows them.
async fn links(f: &F, wb: uuid::Uuid, tab: &str) -> Vec<Value> {
    let r = f
        .call("POST", &format!("/{wb}/tabs/{tab}/open"), &f.a_tok, None)
        .await
        .ok();
    r["sheet"]["extracts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn span(link: &Value) -> [u64; 4] {
    ["r0", "c0", "r1", "c1"].map(|k| link["range"][k].as_u64().unwrap())
}

async fn send(f: &F, wb: uuid::Uuid, ops: Value) -> Value {
    f.ops(wb, "s1", &f.a_tok, ops).await.ok()
}

fn rows(ids: std::ops::RangeInclusive<i64>) -> Vec<Row> {
    ids.map(|i| vec![json!(i), json!("east"), json!(format!("{i}.00"))])
        .collect()
}

/// Columns from F on, as rows of text.
async fn at_f(f: &F, wb: uuid::Uuid, tab: &str) -> Vec<(u64, u64, String)> {
    let all = f.inputs(wb, tab).await.into_iter();
    all.filter(|(_, c, _)| *c >= 5).collect()
}

#[tokio::test]
async fn update_replaces_the_block_in_place() {
    let f = fixture().await;
    let c = f.orders().await.at(2, 5);
    f.audited().await;
    let link = linked(&f, &c, &f.a_tok).await;
    assert_eq!(link["object"], "orders");
    assert_eq!(f.columns(c.wb, "s1").await, ["id", "region", "salary"]);
    assert_eq!(span(&link), [2, 5, 8, 7]);
    assert_eq!(links(&f, c.wb, "s1").await, std::slice::from_ref(&link));
    let audit = f.audited().await;
    assert_eq!(
        (audit[0].0.as_str(), &audit[0].1["linked"]),
        ("sheet.extract", &json!(true))
    );
    // What people typed inside goes; what stands beside it, and a colour inside it, stays.
    send(
        &f,
        c.wb,
        json!([{ "op": "set", "r": 3, "c": 6, "input": "mine" },
               { "op": "set", "r": 3, "c": 8, "input": "beside" },
               { "op": "format", "range": { "r0": 4, "c0": 5, "r1": 4, "c1": 5 },
                 "style": { "fill": "#ff0000", "num_fmt": "0%" } }]),
    )
    .await;
    *f.engine.rows.lock().unwrap() = rows(11..=16);
    f.audited().await;
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["rows"], 6);
    let new = &r["extracts"][0];
    assert_eq!((&new["id"], span(new)), (&link["id"], [2, 5, 8, 7]));
    assert_ne!(new["at"], link["at"]);
    let cells = f.cells(c.wb, "s1").await;
    let input = |r: u64, col: u64| {
        let x = cells.iter().find(|x| x["r"] == r && x["c"] == col);
        x.map(|x| x["i"].clone())
    };
    assert_eq!(input(2, 5), Some(json!("id")));
    assert_eq!(input(3, 5), Some(json!("11")));
    assert_eq!(input(3, 6), Some(json!("east")));
    assert_eq!(input(3, 8), Some(json!("beside")));
    let red = cells.iter().find(|x| x["r"] == 4 && x["c"] == 5).unwrap();
    assert_eq!((&red["i"], &red["f"]), (&json!("12"), &Value::Null));
    assert_ne!(red["s"], 0, "the colour stays");
    let audit = f.audited().await;
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].0, "sheet.extract_update");
    assert_eq!(
        (
            &audit[0].1["linked"],
            &audit[0].1["object"],
            &audit[0].1["rows"]
        ),
        (&json!(true), &json!("orders"), &json!(6))
    );
}

#[tokio::test]
async fn update_growing_into_filled_cells_is_refused() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    send(
        &f,
        c.wb,
        json!([{ "op": "set", "r": 8, "c": 6, "input": "note" }]),
    )
    .await;
    *f.engine.rows.lock().unwrap() = rows(1..=8);
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    let one = json!({ "r0": 8, "c0": 6, "r1": 8, "c1": 6 });
    assert_eq!(
        (&p["blocked_by"]["kind"], &p["blocked_by"]["range"]),
        (&json!("cells"), &one)
    );
    let before = f.state(c.wb).await;
    let r = update(&f, &c, &link, &f.a_tok).await;
    r.is(409, "extract_target_not_empty");
    assert_eq!(r.body["details"]["range"], one);
    assert_eq!(f.state(c.wb).await, before, "the old block is whole");
    // Up to the note it fits.
    *f.engine.rows.lock().unwrap() = rows(1..=7);
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(span(&r["extracts"][0]), [0, 5, 7, 7]);
}

#[tokio::test]
async fn an_update_does_not_grow_into_another_linked_block() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let below = c.clone().at(9, 5);
    linked(&f, &below, &f.a_tok).await;
    // Its first rows are empty now, but they are still the other block's.
    let rows_9 = json!({ "r0": 9, "c0": 5, "r1": 12, "c1": 7 });
    send(
        &f,
        c.wb,
        json!([{ "op": "clear", "range": rows_9, "what": "contents" }]),
    )
    .await;
    *f.engine.rows.lock().unwrap() = rows(1..=10);
    update(&f, &c, &link, &f.a_tok)
        .await
        .is(409, "extract_target_not_empty");
    // Two links of one table are updated apart.
    *f.engine.rows.lock().unwrap() = rows(21..=22);
    update(&f, &c, &link, &f.a_tok).await.ok();
    let all = links(&f, c.wb, "s1").await;
    assert_eq!(
        all.iter().map(span).collect::<Vec<_>>(),
        [[0, 5, 2, 7], [9, 5, 15, 7]]
    );
}

#[tokio::test]
async fn update_shrinking_clears_the_old_rows() {
    let f = fixture().await;
    f.engine.set(
        vec![col("id", "bigint"), col("day", "date")],
        (1..=6)
            .map(|i| vec![json!(i), json!("2024-01-02")])
            .collect(),
    );
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    f.engine.rows.lock().unwrap().truncate(2);
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(span(&r["extracts"][0]), [0, 5, 2, 6]);
    let cells = f.cells(c.wb, "s1").await;
    let left: Vec<_> = cells.iter().filter(|x| x["r"].as_u64() > Some(2)).collect();
    assert!(
        left.is_empty(),
        "no value and no date format is left: {left:?}"
    );
    assert_eq!(at_f(&f, c.wb, "s1").await.len(), 6);
}

#[tokio::test]
async fn update_runs_as_the_person_clicking() {
    let f = fixture().await;
    let all = f.engine.rows.lock().unwrap().clone();
    let own = |r: std::ops::Range<usize>| all[r].to_vec();
    f.engine.rows_for.lock().unwrap().insert(f.a, own(0..4));
    f.engine.rows_for.lock().unwrap().insert(f.b, own(4..6));
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let reads = f.engine.reads().len();
    let r = update(&f, &c, &link, &f.b_tok).await.ok();
    assert_eq!(r["extract"]["rows"], 2);
    let ids: Vec<String> = at_f(&f, c.wb, "s1")
        .await
        .into_iter()
        .filter(|(r, c, _)| *r > 0 && *c == 5)
        .map(|(_, _, v)| v)
        .collect();
    assert_eq!(
        ids,
        ["5", "6"],
        "the rows of who clicked, not of who made the link"
    );
    let who: Vec<_> = f.engine.reads()[reads..].iter().map(|(u, _)| *u).collect();
    assert_eq!(who, [f.b]);
}

#[tokio::test]
async fn update_checks_every_permission_again() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let session = f.session(&c, &f.viewer_tok).await;
    let r = preview(&f, &c, &link, &session, &f.viewer_tok).await;
    assert_eq!(r.status, 403);
    refused(&f, &c, &link, &f.writer_tok, 403, "extract_forbidden").await;
    refused(&f, &c, &link, &f.b_tok, 403, "session_forbidden").await;
    f.setting("paste_from_data", json!("block")).await;
    refused(&f, &c, &link, &f.a_tok, 403, "extract_blocked").await;
    f.setting("paste_from_data", json!("allow")).await;
    // A column masked since: named by the preview, left empty by the write, still in the link.
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    f.mask("salary").await;
    let before = f.state(c.wb).await;
    let op = update_op(&link, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    assert_eq!(f.state(c.wb).await, before);
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["skipped"], json!(["salary"]));
    assert_eq!(span(&r["extracts"][0]), [0, 5, 6, 7]);
    assert!(at_f(&f, c.wb, "s1").await.iter().all(|x| x.1 < 7));
    // Who may no longer read the table.
    f.engine.forbidden.lock().unwrap().insert(f.a);
    let op = update_op(&link, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(403, "source_forbidden");
}

#[tokio::test]
async fn a_review_of_an_update_is_for_the_link_as_it_is() {
    let f = fixture().await;
    let c = f.orders().await.at(6, 5);
    let link = linked(&f, &c, &f.a_tok).await;
    let other = linked(&f, &c.clone().at(20, 5), &f.a_tok).await;
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    let op = update_op(&other, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    // Someone made room inside the block since: more cells would be replaced than were shown.
    let rows = json!([{ "op": "insert_rows", "at": 10, "count": 1 }]);
    send(&f, c.wb, rows).await;
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    let rows = json!([{ "op": "insert_rows", "at": 7, "count": 1 }]);
    send(&f, c.wb, rows).await;
    let op = update_op(&link, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    let missing = json!({ "id": "nope" });
    let r = preview(&f, &c, &missing, &session, &f.a_tok).await;
    r.is(400, "invalid_op");
    let op = update_op(&missing, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(400, "invalid_op");
    let r = preview(&f, &c, &json!({ "id": null }), &session, &f.a_tok).await;
    r.is(400, "invalid_input");
}

/// The schedule and "Run now" are one function (`refresh::point::run_point`).
#[tokio::test]
async fn scheduled_refresh_never_touches_an_extract() {
    let f = fixture().await;
    let c = f.orders().await;
    linked(&f, &c, &f.a_tok).await;
    let policy = json!({ "mode": "manual", "schedule": null, "enabled": true });
    let r = f
        .call(
            "PUT",
            &format!("/{}/refresh", c.wb),
            &f.owner_tok,
            Some(policy),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let before = f.state(c.wb).await;
    *f.engine.rows.lock().unwrap() = rows(50..=60);
    *f.engine.snap.lock().unwrap() = 2;
    let reads = f.engine.reads().len();
    let r = f
        .call(
            "POST",
            &format!("/{}/refresh/run", c.wb),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(f.state(c.wb).await, before);
    assert_eq!(f.engine.reads().len(), reads);
}

#[tokio::test]
async fn link_moves_with_inserted_rows() {
    let f = fixture().await;
    let c = f.orders().await.at(12, 5);
    let link = linked(&f, &c, &f.a_tok).await;
    let now = || async {
        links(&f, c.wb, "s1")
            .await
            .iter()
            .map(span)
            .collect::<Vec<_>>()
    };
    let line = |op: &str, at: u32, count: u32| json!([{ "op": op, "at": at, "count": count }]);
    // (op, at, count) → the block afterwards; each is undone before the next.
    for (op, at, count, want) in [
        ("insert_rows", 11, 2, [14, 5, 20, 7]),
        ("insert_rows", 12, 1, [13, 5, 19, 7]),
        ("insert_rows", 15, 2, [12, 5, 20, 7]),
        ("insert_rows", 19, 2, [12, 5, 18, 7]),
        ("insert_cols", 5, 1, [12, 6, 18, 8]),
        ("insert_cols", 6, 1, [12, 5, 18, 8]),
        ("delete_rows", 11, 1, [11, 5, 17, 7]),
        ("delete_rows", 11, 3, [11, 5, 15, 7]),
        ("delete_rows", 14, 2, [12, 5, 16, 7]),
        ("delete_rows", 17, 9, [12, 5, 16, 7]),
        ("delete_rows", 13, 6, [12, 5, 12, 7]),
        ("delete_cols", 5, 1, [12, 5, 18, 6]),
        ("delete_cols", 6, 9, [12, 5, 18, 5]),
    ] {
        let before = f.state(c.wb).await.1;
        let r = send(&f, c.wb, line(op, at, count)).await;
        assert_eq!(now().await, [want], "{op} {at} {count}");
        send(&f, c.wb, r["inverse"].clone()).await;
        assert_eq!(f.state(c.wb).await.1, before, "undo of {op} {at} {count}");
    }
    // The update goes where the block went.
    send(&f, c.wb, line("insert_rows", 11, 3)).await;
    update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(now().await, [[15, 5, 21, 7]]);
    assert_eq!(at_f(&f, c.wb, "s1").await[0].0, 15);
    // A block of one cell is a block too.
    f.engine.set(vec![col("n", "bigint")], vec![vec![json!(1)]]);
    let one = f.orders().await.bare();
    linked(&f, &one, &f.a_tok).await;
    send(&f, one.wb, line("insert_cols", 5, 1)).await;
    assert_eq!(span(&links(&f, one.wb, "s1").await[0]), [0, 6, 0, 6]);
}

#[tokio::test]
async fn a_moved_block_takes_its_link_along() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let mv = |r0: u32, to: &str| {
        json!([{ "op": "move", "tab": to, "src": { "tab": "s1", "range":
                 { "r0": r0, "c0": 5, "r1": 6, "c1": 7 } }, "dst": { "r": 30, "c": 2 } }])
    };
    let before = f.state(c.wb).await.1;
    // Part of it: the rest stays the block.
    let r = send(&f, c.wb, mv(3, "s1")).await;
    assert_eq!(span(&links(&f, c.wb, "s1").await[0]), [0, 5, 6, 7]);
    send(&f, c.wb, r["inverse"].clone()).await;
    for to in ["s1", "s2"] {
        let r = send(&f, c.wb, mv(0, to)).await;
        let there = links(&f, c.wb, to).await;
        assert_eq!(there.len(), 1);
        assert_eq!(
            (&there[0]["id"], span(&there[0])),
            (&link["id"], [30, 2, 36, 4])
        );
        assert_eq!(links(&f, c.wb, "s1").await.len(), usize::from(to == "s1"));
        let moved = f.state(c.wb).await.1;
        let u = send(&f, c.wb, r["inverse"].clone()).await;
        assert_eq!(f.state(c.wb).await.1, before, "undo of a move to {to}");
        let u = send(&f, c.wb, u["inverse"].clone()).await;
        assert_eq!(f.state(c.wb).await.1, moved, "redo of a move to {to}");
        send(&f, c.wb, u["inverse"].clone()).await;
    }
    // On another sheet it is updated there.
    send(&f, c.wb, mv(0, "s2")).await;
    let mut there = c.clone();
    there.tab = "s2";
    *f.engine.rows.lock().unwrap() = rows(7..=7);
    update(&f, &there, &link, &f.a_tok).await.ok();
    assert_eq!(f.inputs(c.wb, "s2").await.len(), 6);
}

#[tokio::test]
async fn deleting_the_block_removes_the_link() {
    let f = fixture().await;
    // Below the table, whose rows may not be cut.
    let c = f.orders().await.at(10, 5);
    let link = linked(&f, &c, &f.a_tok).await;
    let clear = |what: &str, r1: u32| {
        json!([{ "op": "clear", "what": what,
                 "range": { "r0": 10, "c0": 5, "r1": r1, "c1": 7 } }])
    };
    for (ops, stays) in [
        (
            json!([{ "op": "delete_rows", "at": 10, "count": 7 }]),
            false,
        ),
        (json!([{ "op": "delete_cols", "at": 4, "count": 9 }]), false),
        (clear("contents", 16), false),
        (clear("all", 19), false),
        (clear("formats", 16), true),
        (clear("contents", 15), true),
        (json!([{ "op": "extract_unlink", "id": link["id"] }]), false),
    ] {
        let before = f.state(c.wb).await.1;
        let r = send(&f, c.wb, ops.clone()).await;
        assert_eq!(
            links(&f, c.wb, "s1").await.len(),
            usize::from(stays),
            "{ops}"
        );
        let after = f.state(c.wb).await.1;
        let u = send(&f, c.wb, r["inverse"].clone()).await;
        assert_eq!(f.state(c.wb).await.1, before, "undo of {ops}");
        let u = send(&f, c.wb, u["inverse"].clone()).await;
        assert_eq!(f.state(c.wb).await.1, after, "redo of {ops}");
        send(&f, c.wb, u["inverse"].clone()).await;
    }
    // Unlinked, the cells stay and nothing can update them.
    let r = send(
        &f,
        c.wb,
        json!([{ "op": "extract_unlink", "id": link["id"] }]),
    )
    .await;
    assert!(r["extracts"].is_null());
    assert_eq!(at_f(&f, c.wb, "s1").await.len(), 21);
    let session = f.session(&c, &f.a_tok).await;
    preview(&f, &c, &link, &session, &f.a_tok)
        .await
        .is(400, "invalid_op");
    let again = json!([{ "op": "extract_unlink", "id": link["id"] }]);
    f.ops(c.wb, "s1", &f.a_tok, again)
        .await
        .is(400, "invalid_op");
}

#[tokio::test]
async fn undo_of_update_restores_values_and_link() {
    let f = fixture().await;
    f.engine.set(
        vec![col("id", "bigint"), col("day", "date")],
        (1..=6)
            .map(|i| vec![json!(i), json!("2024-01-02")])
            .collect(),
    );
    let c = f.orders().await;
    linked(&f, &c, &f.a_tok).await;
    let link = links(&f, c.wb, "s1").await.remove(0);
    // An own value, format and merge inside the block come back too.
    send(
        &f,
        c.wb,
        json!([{ "op": "set", "r": 5, "c": 5, "input": "=1+1" },
               { "op": "set", "r": 5, "c": 6, "input": "" },
               { "op": "merge", "range": { "r0": 5, "c0": 5, "r1": 5, "c1": 6 }, "mode": "all" },
               { "op": "format", "range": { "r0": 1, "c0": 5, "r1": 2, "c1": 6 },
                 "style": { "num_fmt": "0.00", "fill": "#ff0000" } }]),
    )
    .await;
    for n in [2, 6, 9] {
        *f.engine.rows.lock().unwrap() = (0..n)
            .map(|i| vec![json!(i + 100), json!("2025-01-02")])
            .collect();
        let before = f.state(c.wb).await.1;
        let r = update(&f, &c, &link, &f.a_tok).await.ok();
        let after = f.state(c.wb).await.1;
        assert!(r["merges"][0]["ranges"].as_array().unwrap().is_empty());
        let calls = f.engine.calls();
        let u = send(&f, c.wb, r["inverse"].clone()).await;
        assert_eq!(
            f.state(c.wb).await.1,
            before,
            "undo of an update to {n} rows"
        );
        assert_eq!(links(&f, c.wb, "s1").await, std::slice::from_ref(&link));
        let u = send(&f, c.wb, u["inverse"].clone()).await;
        assert_eq!(
            f.state(c.wb).await.1,
            after,
            "redo of an update to {n} rows"
        );
        send(&f, c.wb, u["inverse"].clone()).await;
        assert_eq!(f.engine.calls(), calls, "the source is not asked again");
    }
    // A merge over the edge of the block is in the way.
    send(
        &f,
        c.wb,
        json!([{ "op": "merge", "range": { "r0": 6, "c0": 6, "r1": 7, "c1": 6 }, "mode": "all" }]),
    )
    .await;
    let before = f.state(c.wb).await;
    let r = update(&f, &c, &link, &f.a_tok).await;
    r.is(409, "extract_target_not_empty");
    assert_eq!(f.state(c.wb).await, before);
}

/// More than the 1 MB other routes take: the undo sends every old value back.
#[tokio::test]
async fn undo_of_an_update_of_a_large_block_fits_in_one_request() {
    let f = fixture().await;
    let text = |v: &str| {
        (0..80)
            .map(|_| vec![json!(v.repeat(30_000))])
            .collect::<Vec<Row>>()
    };
    f.engine.set(vec![col("t", "varchar")], text("a"));
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let before = f.state(c.wb).await.1;
    *f.engine.rows.lock().unwrap() = text("b");
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert!(r["inverse"].to_string().len() > 2_000_000);
    send(&f, c.wb, r["inverse"].clone()).await;
    assert_eq!(f.state(c.wb).await.1, before);
}

#[tokio::test]
async fn update_after_the_table_is_deleted_is_extract_source_gone() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    send(&f, c.wb, json!([{ "op": "object_delete", "id": "orders" }])).await;
    assert_eq!(
        links(&f, c.wb, "s1").await,
        std::slice::from_ref(&link),
        "the link stays"
    );
    let before = f.state(c.wb).await;
    let r = preview(&f, &c, &link, &session, &f.a_tok).await;
    r.is(409, "extract_source_gone");
    let op = update_op(&link, &session, &p);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_source_gone");
    assert_eq!(f.state(c.wb).await, before);
}

/// The columns of the block as text, a row at a time, `-` where a cell is empty.
async fn block(f: &F, wb: uuid::Uuid, columns: std::ops::Range<u64>) -> Vec<String> {
    let cells = at_f(f, wb, "s1").await;
    let rows = 0..=cells.iter().map(|x| x.0).max().unwrap_or(0);
    let cell = |r: u64, c: u64| {
        let x = cells.iter().find(|x| x.0 == r && x.1 == c);
        x.map_or("-", |x| x.2.as_str())
    };
    let row = |r| columns.clone().map(|c| cell(r, c)).collect::<Vec<_>>();
    rows.map(|r| row(r).join(" ")).collect()
}

/// A column that is masked, or that the table lost, stays empty in its place: a formula over the
/// column after it never reads another one. It comes back when the person may see it again.
#[tokio::test]
async fn a_column_masked_or_lost_since_keeps_its_place_in_the_block() {
    let f = fixture().await;
    *f.engine.rows.lock().unwrap() = rows(1..=3);
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let sum = json!([{ "op": "set", "r": 0, "c": 12, "input": "=SUM(H2:H4)" }]);
    send(&f, c.wb, sum).await;
    let total = || async {
        let cells = f.cells(c.wb, "s1").await;
        let x = cells.iter().find(|x| x["r"] == 0 && x["c"] == 12);
        x.unwrap()["v"].clone()
    };
    let was = total().await;
    // Lost by the table; a new column does not join.
    let all = f.engine.columns.lock().unwrap().clone();
    f.engine.set(
        vec![
            col("id", "bigint"),
            col("extra", "bigint"),
            col("salary", "decimal(12, 2)"),
        ],
        (1..=3)
            .map(|i| vec![json!(i), json!(9), json!(format!("{i}.00"))])
            .collect(),
    );
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    assert_eq!(p["blank"], json!(["region"]));
    assert_eq!((&p["columns"], span(&p)), (&json!(2), [0, 5, 3, 7]));
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["skipped"], json!(["region"]));
    assert_eq!(r["extract"]["columns"], 2);
    let lines = block(&f, c.wb, 5..8).await;
    assert_eq!(lines, ["id - salary", "1 - 1.00", "2 - 2.00", "3 - 3.00"]);
    assert_eq!(total().await, was);
    // Back, and masked.
    f.engine.set(all, rows(1..=3));
    let rule = f.mask("region").await;
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    assert_eq!(p["blank"], json!(["region"]));
    let r = update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(r["extract"]["skipped"], json!(["region"]));
    assert_eq!(block(&f, c.wb, 5..8).await, lines);
    assert_eq!(total().await, was);
    f.unmask(&rule).await;
    update(&f, &c, &link, &f.a_tok).await.ok();
    let lines = block(&f, c.wb, 5..8).await;
    assert_eq!(lines[1], "1 east 1.00");
    assert_eq!(total().await, was);
    // None of its columns is left.
    f.engine
        .set(vec![col("other", "bigint")], vec![vec![json!(1)]]);
    let before = f.state(c.wb).await;
    update(&f, &c, &link, &f.a_tok).await.is(400, "invalid_op");
    assert_eq!(f.state(c.wb).await, before);
}

/// Columns inserted into the block or deleted from it leave the others where they are too.
#[tokio::test]
async fn a_column_inserted_into_or_deleted_from_the_block_moves_no_other() {
    let f = fixture().await;
    *f.engine.rows.lock().unwrap() = rows(1..=2);
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    for (op, at, count, line) in [
        ("insert_cols", 6, 2, "1 - - east 1.00 -"),
        ("insert_cols", 7, 1, "1 east - 1.00 - -"),
        ("delete_cols", 6, 1, "1 1.00 - - - -"),
        ("delete_cols", 5, 2, "1.00 - - - - -"),
        ("delete_cols", 4, 2, "1.00 - - - - -"),
        ("delete_cols", 7, 4, "1 east - - - -"),
    ] {
        let edit = json!([{ "op": op, "at": at, "count": count }]);
        let done = send(&f, c.wb, edit).await;
        let shown = block(&f, c.wb, 5..11).await;
        let r = update(&f, &c, &link, &f.a_tok).await.ok();
        let after = block(&f, c.wb, 5..11).await;
        let what = format!("{op} {at} {count}");
        if (op, at) != ("delete_cols", 4) {
            assert_eq!(after, shown, "{what}: the same rows again");
            assert_eq!(after[1], line, "{what}");
        }
        assert!(!r["extract"]["skipped"].to_string().contains("\"\""), "{r}");
        send(&f, c.wb, r["inverse"].clone()).await;
        send(&f, c.wb, done["inverse"].clone()).await;
        assert_eq!(block(&f, c.wb, 5..8).await[1], "1 east 1.00", "{what}");
    }
    update(&f, &c, &link, &f.a_tok).await.ok();
    assert_eq!(block(&f, c.wb, 5..8).await[1], "1 east 1.00");
}

#[tokio::test]
async fn a_copy_of_the_sheet_has_the_values_and_no_link() {
    let f = fixture().await;
    let c = f.orders().await;
    let mut on = c.clone();
    on.tab = "s2";
    let link = linked(&f, &on, &f.a_tok).await;
    let put = |doc: Value| {
        let f = &f;
        async move {
            let rev = f.rev(c.wb).await.to_string();
            let h = [("if-match", rev.as_str())];
            let body = json!({ "doc": doc });
            f.call_with("PUT", &format!("/{}", c.wb), &f.a_tok, &h, Some(body))
                .await
                .ok()["doc"]
                .clone()
        }
    };
    // What the app does for "Duplicate": a new tab with the content of the old one.
    let mut doc = f.get(c.wb).await;
    let mut copy = doc["tabs"][1].clone();
    copy["key"] = json!("s3");
    copy["name"] = json!("Copy");
    doc["tabs"].as_array_mut().unwrap().push(copy);
    put(doc).await;
    assert_eq!(f.inputs(c.wb, "s3").await, f.inputs(c.wb, "s2").await);
    assert_eq!(links(&f, c.wb, "s3").await, Vec::<Value>::new());
    assert_eq!(links(&f, c.wb, "s2").await, std::slice::from_ref(&link));
    // Copying the cells carries none either.
    let range = json!({ "r0": 0, "c0": 5, "r1": 6, "c1": 7 });
    send(
        &f,
        c.wb,
        json!([{ "op": "copy", "tab": "s1", "src": { "tab": "s2", "range": range },
                 "dst": range, "mode": "all" }]),
    )
    .await;
    assert_eq!(links(&f, c.wb, "s1").await, Vec::<Value>::new());
    // A deleted sheet that comes back (an undo in the app) has its link again.
    let doc_with = f.get(c.wb).await;
    let mut without = doc_with.clone();
    without["tabs"].as_array_mut().unwrap().remove(1);
    put(without).await;
    put(doc_with).await;
    assert_eq!(links(&f, c.wb, "s2").await, std::slice::from_ref(&link));
}

#[tokio::test]
async fn a_sheet_holds_at_most_50_links_and_a_relink_is_checked() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = |id: &str, r0: u32| {
        json!({ "id": id, "object": "orders", "header": true, "columns": ["id"],
                "at": "2026-12-26T01:02:03Z",
                "range": { "r0": r0, "c0": 5, "r1": r0, "c1": 5 } })
    };
    let relink = |l: Value| f.relink(c.wb, "s1", f.a, &l);
    let many: Vec<Value> = (0..50)
        .map(|i| relink(link(&format!("l{i}"), i + 20)))
        .collect();
    send(&f, c.wb, json!(many)).await;
    let before = f.state(c.wb).await;
    let mut wide = link("w", 200);
    wide["range"]["c1"] = json!(702);
    let mut turned = link("t", 200);
    turned["range"]["r1"] = json!(100);
    let mut none = link("n", 200);
    none["columns"] = json!([]);
    for bad in [link("more", 200), link("", 200), wide, turned, none] {
        f.ops(c.wb, "s1", &f.a_tok, json!([relink(bad)]))
            .await
            .is(400, "invalid_op");
    }
    // In place of one that is there, but not over another.
    f.ops(c.wb, "s1", &f.a_tok, json!([relink(link("l0", 21))]))
        .await
        .is(400, "invalid_op");
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let mut op = f.accepted(&c, &session, &p);
    op["link"] = json!(true);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(400, "invalid_op");
    assert_eq!(f.state(c.wb).await, before);
    send(&f, c.wb, json!([relink(link("l0", 300))])).await;
    assert_eq!(links(&f, c.wb, "s1").await.len(), 50);
}

/// A made-up link gives nothing: the update asks for every right and reads what its caller sees.
#[tokio::test]
async fn a_forged_link_does_not_show_a_masked_column() {
    let f = fixture().await;
    f.mask("salary").await;
    let c = f.orders().await;
    let link = json!({ "id": "x1", "object": "orders", "header": true, "columns": ["salary", "id"],
                       "at": "2026-12-26T01:02:03Z",
                       "range": { "r0": 0, "c0": 5, "r1": 0, "c1": 6 } });
    send(&f, c.wb, json!([f.relink(c.wb, "s1", f.a, &link)])).await;
    let session = f.session(&c, &f.a_tok).await;
    let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
    assert_eq!(p["masked"], json!(["salary"]));
    let mut op = update_op(&link, &session, &p);
    op["skip_columns"] = json!([]);
    f.ops(c.wb, "s1", &f.a_tok, json!([op]))
        .await
        .is(409, "extract_review_changed");
    update(&f, &c, &link, &f.a_tok).await.ok();
    assert!(at_f(&f, c.wb, "s1")
        .await
        .iter()
        .all(|x| !x.2.contains(".50")));
}

/// The empty end of a block is not pushed over the sheet's edge either.
#[tokio::test]
async fn an_insert_does_not_push_a_block_off_the_sheet() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = json!({ "id": "x1", "object": "orders", "header": true, "columns": ["id"],
                       "at": "2026-12-26T01:02:03Z",
                       "range": { "r0": 99_990, "c0": 700, "r1": 99_998, "c1": 700 } });
    send(&f, c.wb, json!([f.relink(c.wb, "s1", f.a, &link)])).await;
    for (op, fits) in [("insert_rows", 1), ("insert_cols", 1)] {
        let insert = |n: u32| json!([{ "op": op, "at": 20, "count": n }]);
        let before = f.state(c.wb).await;
        f.ops(c.wb, "s1", &f.a_tok, insert(fits + 1))
            .await
            .is(400, "invalid_op");
        assert_eq!(f.state(c.wb).await, before);
        send(&f, c.wb, insert(fits)).await;
    }
    assert_eq!(
        span(&links(&f, c.wb, "s1").await[0]),
        [99_991, 701, 99_999, 701]
    );
}

/// Only what an undo step recorded goes back, by the person it was for, to the same sheet.
/// Anything else is refused and changes nothing.
#[tokio::test]
async fn a_relink_that_no_undo_recorded_is_refused() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let off = json!([{ "op": "extract_unlink", "id": link["id"] }]);
    let undo = send(&f, c.wb, off).await["inverse"][0].clone();
    let keys: Vec<&String> = undo.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["op", "tab", "seal"]);
    let seal = undo["seal"].as_str().unwrap().to_string();
    let other = f.orders().await;
    let before = (f.state(c.wb).await, f.state(other.wb).await);
    f.audited().await;
    let calls = f.engine.calls();
    let with = |tab: &str, seal: &str| json!({ "op": "extract_relink", "tab": tab, "seal": seal });
    // One letter of it changed, at the front, in the middle, at the end.
    let mut bad: Vec<Value> = [0, seal.len() / 2, seal.len() - 2]
        .into_iter()
        .map(|i| {
            let mut s = seal.clone().into_bytes();
            s[i] = if s[i] == b'A' { b'B' } else { b'A' };
            with("s1", &String::from_utf8(s).unwrap())
        })
        .collect();
    bad.extend([
        with("s1", ""),
        with("s1", "AAAA"),
        with("s1", &seal[..20]),
        with("s2", &seal),
    ]);
    for bad in bad {
        let r = f.ops(c.wb, "s1", &f.a_tok, json!([bad])).await;
        r.is(400, "invalid_op");
        // In a list of ops the whole request is refused.
        let set = json!({ "op": "set", "r": 30, "c": 0, "input": "x" });
        let r = f.ops(c.wb, "s1", &f.a_tok, json!([set, bad])).await;
        r.is(400, "invalid_op");
        assert_eq!(r.body["details"]["index"], 1);
    }
    for made_up in [
        json!({ "op": "extract_relink", "tab": "s1" }),
        json!({ "op": "extract_relink", "tab": "s1", "seal": seal, "link": link }),
        json!({ "op": "extract_relink", "tab": "s1", "seal": seal, "step": { "link": link } }),
    ] {
        let r = f.ops(c.wb, "s1", &f.a_tok, json!([made_up])).await;
        r.is(400, "invalid_input");
    }
    // Another person's step, and another workbook's.
    let r = f.ops(c.wb, "s1", &f.b_tok, json!([undo])).await;
    r.is(400, "invalid_op");
    let r = f.ops(other.wb, "s1", &f.a_tok, json!([undo])).await;
    r.is(400, "invalid_op");
    assert_eq!((f.state(c.wb).await, f.state(other.wb).await), before);
    assert_eq!(f.engine.calls(), calls, "nothing was asked of the source");
    assert!(f.audited().await.is_empty());
    send(&f, c.wb, json!([undo])).await;
    assert_eq!(links(&f, c.wb, "s1").await, [link]);
}

/// Putting a link back needs write access, reads and shows nothing, and gives no right to an
/// update: that asks for `sheet:export` again.
#[tokio::test]
async fn a_relink_gives_no_right() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let off = json!([{ "op": "extract_unlink", "id": link["id"] }]);
    let r = f.ops(c.wb, "s1", &f.writer_tok, off).await.ok();
    let undo = r["inverse"].clone();
    let before = f.state(c.wb).await;
    for tok in [&f.viewer_tok, &f.exporter_tok] {
        let r = f.ops(c.wb, "s1", tok, undo.clone()).await;
        assert_eq!(r.status, 403, "{:?}", r.body);
    }
    assert_eq!(f.state(c.wb).await, before);
    f.audited().await;
    let calls = f.engine.calls();
    let r = f.ops(c.wb, "s1", &f.writer_tok, undo).await.ok();
    assert_eq!(r["changed"], json!([]));
    assert_eq!(r["extracts"], json!([link]));
    assert_eq!(f.engine.calls(), calls);
    refused(&f, &c, &link, &f.writer_tok, 403, "extract_forbidden").await;
}

/// Column names of the table reach nobody who may not read it: not with the links of an open or
/// an edit, and not in the undo of one. With the header off they are in no cell either.
#[tokio::test]
async fn a_link_does_not_tell_the_tables_columns() {
    let f = fixture().await;
    // Whole names: a seal is random text, in which a short one turns up by chance.
    let named = |v: &Value| {
        ["zqname", "zqpay"]
            .iter()
            .any(|n| v.to_string().contains(n))
    };
    f.engine.set(
        vec![col("zqname", "bigint"), col("zqpay", "bigint")],
        vec![vec![json!(1), json!(2)]],
    );
    let c = f.orders().await.bare().at(12, 5);
    let link = linked(&f, &c, &f.a_tok).await;
    let everyone: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM users")
        .fetch_all(&f.db.pool)
        .await
        .unwrap();
    f.engine.forbidden.lock().unwrap().extend(everyone);
    let open = format!("/{}/tabs/s1/open", c.wb);
    let r = f.call("POST", &open, &f.viewer_tok, None).await.ok();
    assert_eq!(r["sheet"]["extracts"], json!([link]));
    assert!(!named(&r), "{r}");
    for ops in [
        json!([{ "op": "set", "r": 30, "c": 0, "input": "x" }]),
        json!([{ "op": "delete_rows", "at": 12, "count": 1 }]),
        json!([{ "op": "extract_unlink", "id": link["id"] }]),
    ] {
        let r = f.ops(c.wb, "s1", &f.writer_tok, ops).await.ok();
        assert!(!named(&r), "{r}");
        let r = f.ops(c.wb, "s1", &f.writer_tok, r["inverse"].clone()).await;
        assert!(!named(&r.ok()));
    }
    assert_eq!(f.columns(c.wb, "s1").await, ["zqname", "zqpay"]);
}

/// An undo step sent again after somebody typed where the block was puts no link over their
/// cells: an update would replace them without a word.
#[tokio::test]
async fn a_relink_over_cells_changed_since_leaves_them_alone() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let clear = json!([{ "op": "clear", "range": link["range"], "what": "contents" }]);
    let undo = send(&f, c.wb, clear).await["inverse"].clone();
    let all = undo.as_array().unwrap().iter();
    let relink: Vec<&Value> = all.filter(|o| o["op"] == "extract_relink").collect();
    assert_eq!(relink.len(), 1);
    let typed = json!([{ "op": "set", "r": 2, "c": 6, "input": "B typed this" }]);
    f.ops(c.wb, "s1", &f.b_tok, typed).await.ok();
    let r = send(&f, c.wb, json!(relink)).await;
    assert_eq!(r["extracts"], Value::Null);
    assert_eq!(links(&f, c.wb, "s1").await, Vec::<Value>::new());
    let left = at_f(&f, c.wb, "s1").await;
    assert_eq!(left, [(2, 6, "B typed this".to_string())]);
    // The whole step puts the old cells back, and the link with them.
    send(&f, c.wb, undo).await;
    assert_eq!(links(&f, c.wb, "s1").await, [link]);
}

/// Undo of a clear after the table went: the cells come back, a link to nothing does not. When
/// the same undo brings the table back, the link is there again.
#[tokio::test]
async fn a_relink_to_a_table_that_is_gone_leaves_only_the_cells() {
    let f = fixture().await;
    let c = f.orders().await;
    let link = linked(&f, &c, &f.a_tok).await;
    let full = f.inputs(c.wb, "s1").await;
    let clear = json!({ "op": "clear", "range": link["range"], "what": "contents" });
    let delete = json!({ "op": "object_delete", "id": "orders" });
    let both = send(&f, c.wb, json!([delete, clear])).await;
    send(&f, c.wb, both["inverse"].clone()).await;
    assert_eq!(links(&f, c.wb, "s1").await, std::slice::from_ref(&link));

    send(&f, c.wb, json!([delete])).await;
    let cleared = send(&f, c.wb, json!([clear])).await;
    let r = send(&f, c.wb, cleared["inverse"].clone()).await;
    assert_eq!(f.inputs(c.wb, "s1").await, full);
    assert_eq!(links(&f, c.wb, "s1").await, Vec::<Value>::new());
    // The redo has no link to forget.
    send(&f, c.wb, r["inverse"].clone()).await;
}

/// A table without rows empties its block, header or not, and the block is filled again later.
#[tokio::test]
async fn an_update_from_a_table_without_rows_empties_the_block() {
    let f = fixture().await;
    let some = f.orders().await;
    for c in [some.clone(), some.bare().at(20, 5)] {
        *f.engine.rows.lock().unwrap() = rows(1..=3);
        let link = linked(&f, &c, &f.a_tok).await;
        let full = f.inputs(c.wb, "s1").await;
        f.engine.rows.lock().unwrap().clear();
        let session = f.session(&c, &f.a_tok).await;
        let p = preview(&f, &c, &link, &session, &f.a_tok).await.ok();
        let row = u64::from(c.at.0);
        assert_eq!(
            (&p["cells"], span(&p)),
            (&json!(if c.header { 3 } else { 0 }), [row, 5, row, 7])
        );
        let r = update(&f, &c, &link, &f.a_tok).await.ok();
        assert_eq!(r["extract"]["rows"], 0);
        let left = at_f(&f, c.wb, "s1").await;
        let left: Vec<_> = left.iter().filter(|x| x.0 >= row).collect();
        assert_eq!(left.len(), if c.header { 3 } else { 0 }, "{left:?}");
        let u = send(&f, c.wb, r["inverse"].clone()).await;
        assert_eq!(f.inputs(c.wb, "s1").await, full);
        send(&f, c.wb, u["inverse"].clone()).await;
        *f.engine.rows.lock().unwrap() = rows(1..=3);
        update(&f, &c, &link, &f.a_tok).await.ok();
        assert_eq!(f.inputs(c.wb, "s1").await, full);
        send(
            &f,
            c.wb,
            json!([{ "op": "clear", "range": { "r0": 0, "c0": 5, "r1": 9, "c1": 7 },
                                "what": "contents" }]),
        )
        .await;
    }
}

/// Text of quotes is twice as long in a request: what the limit lets in, a redo can send back.
#[tokio::test]
async fn redo_of_an_extract_of_quotes_fits_in_one_request() {
    let f = fixture().await;
    let quotes = |rows: i64| {
        let text = "\"".repeat(32_000);
        let rows = (0..rows).map(|i| vec![json!(i), json!(text)]).collect();
        f.engine
            .set(vec![col("id", "bigint"), col("t", "varchar")], rows);
    };
    let c = f.orders().await;
    quotes(480);
    let r = f.extract(&c, &f.a_tok).await;
    r.is(413, "extract_too_large");
    quotes(250);
    let r = f.extract(&c, &f.a_tok).await.ok();
    let u = send(&f, c.wb, r["inverse"].clone()).await;
    assert!(u["inverse"].to_string().len() > 15_000_000);
    send(&f, c.wb, u["inverse"].clone()).await;
    assert_eq!(f.inputs(c.wb, "s1").await.len(), 502);
}
