//! G3 B4 — every object op and PUT keep the same limits (C7). DB-gated on `egret_test`.

mod g3_common;

use axum::http::StatusCode;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn tbl(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": "SELECT 1" } })
}

fn insert(object: Value) -> Value {
    json!({ "op": "object_insert", "object": object })
}

async fn objects(f: &Fixture, id: Uuid, tab: usize) -> Value {
    get_workbook(f, id).await["doc"]["tabs"][tab]["objects"].clone()
}

/// A schema-2 workbook with `n` sheets `s1..`, made at switch 2.
async fn book(f: &Fixture, n: usize) -> (Uuid, i64) {
    let tabs: Vec<Value> = (1..=n)
        .map(|i| {
            json!({ "key": format!("s{i}"), "name": format!("Sheet {i}"), "kind": "sheet",
                         "objects": [] })
        })
        .collect();
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": tabs });
    let (s, b) = create_workbook(f, &f.owner_tok, "Book", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = Uuid::parse_str(b["id"].as_str().unwrap()).unwrap();
    (id, current_rev(f, id).await)
}

/// `count` small tables on sheet `tab`, ids `<tab>o<n>`, stacked so none overlap.
async fn fill_sheet_with(f: &Fixture, id: Uuid, tab: &str, count: usize) -> i64 {
    let mut rev = current_rev(f, id).await;
    for chunk in (0..count).collect::<Vec<_>>().chunks(25) {
        let ops: Vec<Value> = chunk
            .iter()
            .map(|n| {
                insert(tbl(
                    &format!("{tab}o{n}"),
                    &format!("T{tab}x{n}"),
                    (*n as u32) * 3,
                    0,
                    1,
                    1,
                ))
            })
            .collect();
        let (s, b) = post_ops_on(f, &f.owner_tok, id, tab, rev, json!(ops)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        rev = b["rev"].as_i64().unwrap();
    }
    rev
}

struct Case {
    name: &'static str,
    /// Objects placed first (one op each).
    setup: Vec<Value>,
    op: Value,
}

fn cases() -> Vec<Case> {
    let base = || insert(tbl("t1", "Orders", 0, 0, 15, 6));
    vec![
        // The last row past the workspace limit (100).
        Case {
            name: "rows/insert",
            setup: vec![],
            op: insert(tbl("t1", "Orders", 90, 0, 15, 6)),
        },
        Case {
            name: "rows/move",
            setup: vec![base()],
            op: json!({ "op": "object_move", "id": "t1", "anchor": { "r": 90, "c": 0 } }),
        },
        Case {
            name: "rows/resize",
            setup: vec![base()],
            op: json!({ "op": "object_resize", "id": "t1", "size": { "rows": 200, "cols": 6 } }),
        },
        Case {
            name: "rows/update",
            setup: vec![base()],
            op: json!({ "op": "object_update", "object": tbl("t1", "Orders", 0, 0, 200, 6) }),
        },
        // The last column past 702.
        Case {
            name: "cols/insert",
            setup: vec![],
            op: insert(tbl("t1", "Orders", 0, 700, 5, 6)),
        },
        Case {
            name: "cols/move",
            setup: vec![base()],
            op: json!({ "op": "object_move", "id": "t1", "anchor": { "r": 0, "c": 700 } }),
        },
        Case {
            name: "cols/resize",
            setup: vec![base()],
            op: json!({ "op": "object_resize", "id": "t1", "size": { "rows": 15, "cols": 800 } }),
        },
        Case {
            name: "cols/update",
            setup: vec![base()],
            op: json!({ "op": "object_update", "object": tbl("t1", "Orders", 0, 0, 15, 800) }),
        },
        // `fill_sheet` turned off at an anchor that no longer fits.
        Case {
            name: "fill/update",
            setup: vec![{
                let mut t = tbl("t1", "Orders", 99_995, 0, 15, 6);
                t["fill_sheet"] = json!(true);
                insert(t)
            }],
            op: json!({ "op": "object_update", "object": tbl("t1", "Orders", 99_995, 0, 15, 6) }),
        },
        // Anchors at the end of the number line.
        Case {
            name: "max/insert",
            setup: vec![],
            op: insert(tbl("t1", "Orders", u32::MAX, 0, 15, 6)),
        },
        Case {
            name: "max/move",
            setup: vec![base()],
            op: json!({ "op": "object_move", "id": "t1", "anchor": { "r": u32::MAX - 2, "c": u32::MAX - 2 } }),
        },
    ]
}

#[tokio::test]
async fn every_object_op_refuses_a_footprint_past_the_limits_and_changes_nothing() {
    let f = fixture(2).await;
    set_limits(&f, json!({ "max_sheet_rows": 100 })).await;
    for case in cases() {
        let (id, mut rev) = book(&f, 1).await;
        for op in &case.setup {
            let (s, b) = post_ops(&f, &f.owner_tok, id, rev, json!([op])).await;
            assert_eq!(s, StatusCode::OK, "{}: setup {b}", case.name);
            rev = b["rev"].as_i64().unwrap();
        }
        let before = objects(&f, id, 0).await;
        let (s, b) = post_ops(&f, &f.owner_tok, id, rev, json!([case.op])).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{}: {b}", case.name);
        assert_eq!(b["code"], "invalid_op", "{}: {b}", case.name);
        assert_eq!(b["details"]["index"], 0, "{}: {b}", case.name);
        assert_eq!(objects(&f, id, 0).await, before, "{}", case.name);
        assert_eq!(current_rev(&f, id).await, rev, "{}", case.name);
    }
}

#[tokio::test]
async fn the_last_row_and_column_pass_and_the_next_is_refused() {
    let f = fixture(2).await;
    set_limits(&f, json!({ "max_sheet_rows": 100 })).await;
    // Rows: anchor 83 + 15 rows + 1 header line ends on row index 99 (the 100th row).
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("t1", "A", 83, 0, 15, 6))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 84, "c": 0 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    // Columns: 697 + 5 columns ends on index 701 (the last, column 702).
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("t1", "A", 0, 697, 5, 5))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_resize", "id": "t1", "size": { "rows": 5, "cols": 6 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn an_object_past_a_lowered_row_limit_can_move_up_shrink_and_be_deleted() {
    let f = fixture(2).await;
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("t1", "A", 90, 0, 15, 6))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    set_limits(&f, json!({ "max_sheet_rows": 95 })).await;
    // Growing it, or moving it further down, stays refused.
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_resize", "id": "t1", "size": { "rows": 20, "cols": 6 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 91, "c": 0 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    // Shrinking (still past the limit), moving up and deleting pass.
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_resize", "id": "t1", "size": { "rows": 10, "cols": 6 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 89, "c": 0 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_delete", "id": "t1" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn the_undo_of_a_legal_op_is_never_refused() {
    let f = fixture(2).await;
    set_limits(&f, json!({ "max_sheet_rows": 100 })).await;
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("t1", "A", 83, 0, 15, 6))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, mv) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 0, "c": 0 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{mv}");
    let (s, u) = post_ops(
        &f,
        &f.owner_tok,
        id,
        mv["rev"].as_i64().unwrap(),
        mv["inverse"].clone(),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{u}");
    assert_eq!(objects(&f, id, 0).await[0]["anchor"]["r"], 83);
}

#[tokio::test]
async fn move_to_a_full_sheet_is_refused() {
    let f = fixture(2).await;
    let (id, _) = book(&f, 2).await;
    let rev = fill_sheet_with(&f, id, "s2", 50).await;
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s1",
        rev,
        json!([insert(tbl("m1", "Mover", 0, 0, 1, 1))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    let before = (objects(&f, id, 0).await, objects(&f, id, 1).await);
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s1",
        rev,
        json!([{ "op": "object_move", "id": "m1", "anchor": { "r": 400, "c": 0 }, "to_tab": "s2" }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
    assert_eq!((objects(&f, id, 0).await, objects(&f, id, 1).await), before);
    // Within the full sheet a move passes (the count does not change).
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s2",
        rev,
        json!([{ "op": "object_move", "id": "s2o0", "anchor": { "r": 400, "c": 0 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn the_fiftieth_object_fits_and_the_fifty_first_does_not() {
    let f = fixture(2).await;
    let (id, _) = book(&f, 1).await;
    let rev = fill_sheet_with(&f, id, "s1", 50).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("x1", "Extra", 400, 0, 1, 1))]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
}

#[tokio::test]
async fn the_two_hundredth_object_in_a_document_fits_and_the_next_does_not() {
    let f = fixture(2).await;
    let (id, _) = book(&f, 5).await;
    for tab in ["s1", "s2", "s3", "s4"] {
        fill_sheet_with(&f, id, tab, if tab == "s4" { 49 } else { 50 }).await;
    }
    let rev = current_rev(&f, id).await;
    // 199 objects: the 200th fits.
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s5",
        rev,
        json!([insert(tbl("y1", "Y1", 0, 0, 1, 1))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s5",
        b["rev"].as_i64().unwrap(),
        json!([insert(tbl("y2", "Y2", 10, 0, 1, 1))]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
}

fn calc(n: usize) -> Value {
    json!((0..n)
        .map(|i| json!({ "id": format!("c_{i}"), "name": format!("Col{i}"), "formula": format!("={i}") }))
        .collect::<Vec<_>>())
}

#[tokio::test]
async fn op_cannot_pass_the_calc_column_cap() {
    let f = fixture(2).await;
    set_limits(&f, json!({ "max_calc_columns": 3 })).await;
    let (id, rev) = book(&f, 1).await;
    let mut t = tbl("t1", "Orders", 0, 0, 15, 6);
    t["calculated"] = calc(3);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, json!([insert(t.clone())])).await;
    assert_eq!(s, StatusCode::OK, "three fit: {b}");
    let rev = b["rev"].as_i64().unwrap();
    let mut four = t.clone();
    four["calculated"] = calc(4);
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": four.clone() }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(
        b["error"]
            .as_str()
            .unwrap_or_default()
            .contains("calculated"),
        "{b}"
    );
    assert_eq!(
        objects(&f, id, 0).await[0]["calculated"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // A new table with four is refused the same way.
    let mut other = tbl("t2", "Other", 40, 0, 5, 3);
    other["calculated"] = calc(4);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, json!([insert(other)])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    // Over a lowered cap: a rename passes, losing a column passes, adding one is refused.
    set_limits(&f, json!({ "max_calc_columns": 2 })).await;
    let mut renamed = t.clone();
    renamed["name"] = json!("Sales");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": renamed }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    let mut fewer = t.clone();
    fewer["name"] = json!("Sales");
    fewer["calculated"] = calc(2);
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": fewer }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    let mut more = t.clone();
    more["name"] = json!("Sales");
    more["calculated"] = calc(3);
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": more }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn put_cannot_place_a_table_over_filled_cells() {
    let f = fixture(2).await;
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "set", "r": 2, "c": 1, "input": "x" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // The sheet's content does not change in this PUT: only an object is added.
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["objects"] = json!([tbl("t1", "Orders", 0, 0, 15, 6)]);
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "object_overlap", "{b}");
    assert_eq!(
        b["error"],
        "That would cover filled cells in A1:F17. Clear them or pick another place."
    );
    assert!(objects(&f, id, 0)
        .await
        .as_array()
        .is_none_or(Vec::is_empty));
    // Beside the cell it saves.
    doc["tabs"][0]["objects"] = json!([tbl("t1", "Orders", 0, 3, 15, 6)]);
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn put_refuses_a_footprint_past_the_row_limit_but_keeps_an_old_one() {
    let f = fixture(2).await;
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("t1", "Orders", 90, 0, 15, 6))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    set_limits(&f, json!({ "max_sheet_rows": 95 })).await;
    // A rename of the workbook's tab keeps the old table where it is: saves.
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["name"] = json!("Renamed");
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // A new table past the limit is refused.
    doc["tabs"][0]["objects"]
        .as_array_mut()
        .unwrap()
        .push(tbl("t2", "More", 92, 8, 3, 2));
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn put_admits_the_last_row_and_refuses_the_next() {
    let f = fixture(2).await;
    set_limits(&f, json!({ "max_sheet_rows": 100 })).await;
    let (id, _) = book(&f, 1).await;
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["objects"] = json!([tbl("t1", "Orders", 84, 0, 15, 6)]);
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc.clone()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    doc["tabs"][0]["objects"] = json!([tbl("t1", "Orders", 83, 0, 15, 6)]);
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// A PUT body that takes object `id` off sheet `from` and puts it on sheet `to`, at `anchor`.
fn moved_doc(doc: &Value, id: &str, from: usize, to: usize, anchor: (u32, u32)) -> Value {
    let mut doc = doc.clone();
    let list = doc["tabs"][from]["objects"].as_array_mut().unwrap();
    let pos = list.iter().position(|o| o["id"] == id).unwrap();
    let mut obj = list.remove(pos);
    obj["anchor"] = json!({ "r": anchor.0, "c": anchor.1 });
    if doc["tabs"][to]["objects"].is_null() {
        doc["tabs"][to]["objects"] = json!([]);
    }
    doc["tabs"][to]["objects"].as_array_mut().unwrap().push(obj);
    doc
}

#[tokio::test]
async fn put_moving_a_table_to_another_sheet_cannot_cover_filled_cells_there() {
    let f = fixture(2).await;
    let (id, rev) = book(&f, 2).await;
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s1",
        rev,
        json!([insert(tbl("t1", "Orders", 0, 0, 15, 6))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s2",
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "set", "r": 2, "c": 1, "input": "x" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let doc = get_workbook(&f, id).await["doc"].clone();
    let rev = current_rev(&f, id).await.to_string();
    // Same anchor and size, other sheet: it would cover B3 of Sheet 2.
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&rev),
        None,
        moved_doc(&doc, "t1", 0, 1, (0, 0)),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "object_overlap", "{b}");
    assert!(objects(&f, id, 1)
        .await
        .as_array()
        .is_none_or(Vec::is_empty));
    // Beside the cell it saves.
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&rev),
        None,
        moved_doc(&doc, "t1", 0, 1, (0, 3)),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// A book whose Sheet 1 holds a table ending on row 106 (index 105), with the limit then lowered to
/// 95: the table is already past it.
async fn book_past_the_limit(f: &Fixture) -> (Uuid, i64) {
    set_limits(f, json!({ "max_sheet_rows": 1000 })).await;
    let (id, rev) = book(f, 2).await;
    let (s, b) = post_ops_on(
        f,
        &f.owner_tok,
        id,
        "s1",
        rev,
        json!([insert(tbl("t1", "Orders", 90, 0, 15, 6))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    set_limits(f, json!({ "max_sheet_rows": 95 })).await;
    (id, b["rev"].as_i64().unwrap())
}

/// An object already past a lowered row limit, moved to another sheet: the PUT and the op answer
/// the same — the same last row or higher passes, further down is refused.
#[tokio::test]
async fn an_object_past_a_lowered_limit_moves_to_another_sheet_alike_by_put_and_by_op() {
    let f = fixture(2).await;
    for (row, ok) in [(90_u32, true), (89, true), (91, false)] {
        let want = if ok {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        };
        let (id, rev) = book_past_the_limit(&f).await;
        let (s, b) = post_ops_on(
            &f,
            &f.owner_tok,
            id,
            "s1",
            rev,
            json!([{ "op": "object_move", "id": "t1",
                     "anchor": { "r": row, "c": 0 }, "to_tab": "s2" }]),
        )
        .await;
        assert_eq!(s, want, "op at row {row}: {b}");
        let (id, _) = book_past_the_limit(&f).await;
        let start = get_workbook(&f, id).await["doc"].clone();
        let rev = current_rev(&f, id).await.to_string();
        let (s, _, b) = put_workbook(
            &f,
            &f.owner_tok,
            id,
            Some(&rev),
            None,
            moved_doc(&start, "t1", 0, 1, (row, 0)),
        )
        .await;
        assert_eq!(s, want, "put at row {row}: {b}");
    }
}

#[tokio::test]
async fn put_moving_a_table_within_its_sheet_cannot_cover_filled_cells() {
    let f = fixture(2).await;
    let (id, rev) = book(&f, 1).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([insert(tbl("t1", "Orders", 0, 8, 15, 6)), { "op": "set", "r": 2, "c": 1, "input": "x" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["objects"][0]["anchor"] = json!({ "r": 0, "c": 0 });
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "object_overlap", "{b}");
}
