//! G3 B3 — a schema-2 document stays editable when the rollout switch goes back to 1, and a
//! schema-1 document never gains or loses objects through the side doors (create, PUT).
//! DB-gated on `egret_test`.

mod g3_common;

use axum::http::StatusCode;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

/// A schema-2 workbook with one table object, made at switch 2. Returns (id, rev).
async fn workbook_with_a_table(f: &Fixture) -> (Uuid, i64) {
    let (id, rev) = make(f).await;
    let (s, b) = post_ops(
        f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": orders_table() }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    (id, b["rev"].as_i64().unwrap())
}

fn objects_of(doc: &Value) -> usize {
    doc["tabs"][0]["objects"].as_array().map_or(0, Vec::len)
}

#[tokio::test]
async fn schema_2_document_accepts_object_ops_at_switch_1() {
    let mut f = fixture(2).await;
    let (id, rev) = make(&f).await;
    f.switch(1);
    let (s, ins) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": orders_table() }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{ins}");
    let rev = ins["rev"].as_i64().unwrap();
    let (s, mv) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 30, "c": 2 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{mv}");
    assert_eq!(
        get_workbook(&f, id).await["doc"]["tabs"][0]["objects"][0]["anchor"]["r"],
        30
    );
    // Undo the move, then the insert.
    let rev = mv["rev"].as_i64().unwrap();
    let (s, undo) = post_ops(&f, &f.owner_tok, id, rev, mv["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{undo}");
    assert_eq!(
        get_workbook(&f, id).await["doc"]["tabs"][0]["objects"][0]["anchor"]["r"],
        0
    );
    let rev = undo["rev"].as_i64().unwrap();
    let (s, undo) = post_ops(&f, &f.owner_tok, id, rev, ins["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{undo}");
    assert_eq!(objects_of(&get_workbook(&f, id).await["doc"]), 0);
}

#[tokio::test]
async fn schema_1_document_refuses_object_ops_at_switch_1() {
    let f = fixture(1).await;
    let (id, rev) = make(&f).await;
    let n = version_rows(&f, id).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": orders_table() }]),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "doc_schema", "{b}");
    assert_eq!(current_rev(&f, id).await, rev, "rev unchanged");
    assert_eq!(version_rows(&f, id).await, n, "nothing stored");
    assert_eq!(get_workbook(&f, id).await["doc"]["schema"], 1);
}

#[tokio::test]
async fn create_with_schema_2_is_refused_at_switch_1() {
    let f = fixture(1).await;
    let (s, b) = create_workbook(&f, &f.owner_tok, "Book", schema_2_sheet_doc()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "doc_schema", "{b}");
    assert_eq!(workbook_rows(&f).await, 0, "no workbook was created");
}

#[tokio::test]
async fn put_cannot_raise_a_schema_1_document_at_switch_1() {
    let f = fixture(1).await;
    let (id, rev) = make(&f).await;
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&rev.to_string()),
        None,
        schema_2_sheet_doc(),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "doc_schema", "{b}");
    assert_eq!(current_rev(&f, id).await, rev, "rev unchanged");
    assert_eq!(get_workbook(&f, id).await["doc"]["schema"], 1);
}

#[tokio::test]
async fn put_of_a_schema_2_document_still_saves_at_switch_1() {
    let mut f = fixture(2).await;
    let (id, rev) = workbook_with_a_table(&f).await;
    f.switch(1);
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    assert_eq!(doc["schema"], 2);
    doc["tabs"][0]["name"] = json!("Renamed");
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev.to_string()), None, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got = get_workbook(&f, id).await;
    assert_eq!(got["doc"]["schema"], 2, "still schema 2");
    assert_eq!(got["doc"]["tabs"][0]["name"], "Renamed");
    assert_eq!(objects_of(&got["doc"]), 1, "the table is kept");
}

#[tokio::test]
async fn a_schema_1_body_over_a_schema_2_document_is_409_and_keeps_its_objects() {
    let mut f = fixture(2).await;
    let (id, rev) = workbook_with_a_table(&f).await;
    f.switch(1);
    // An old client saves its schema-1 copy: that would drop the table.
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&rev.to_string()),
        None,
        sheet_doc(),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "doc_schema", "{b}");
    assert_eq!(current_rev(&f, id).await, rev, "rev unchanged");
    assert_eq!(objects_of(&get_workbook(&f, id).await["doc"]), 1);
}

#[tokio::test]
async fn duplicate_of_a_schema_2_workbook_is_allowed_at_switch_1() {
    let mut f = fixture(2).await;
    let (id, _) = workbook_with_a_table(&f).await;
    f.switch(1);
    let (s, copy) = duplicate(&f, &f.owner_tok, id, "Copy").await;
    assert_eq!(s, StatusCode::CREATED, "{copy}");
    assert_eq!(copy["doc"]["schema"], 2, "{copy}");
    assert_eq!(objects_of(&copy["doc"]), 1, "{copy}");
}

#[tokio::test]
async fn restoring_a_schema_1_version_into_a_schema_2_workbook_at_switch_1_works() {
    let mut f = fixture(1).await;
    let (id, _) = make(&f).await; // version 1, schema 1
    f.switch(2);
    let rev = current_rev(&f, id).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": orders_table() }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(get_workbook(&f, id).await["doc"]["schema"], 2);
    f.switch(1);
    let (s, restored) = restore(&f, &f.owner_tok, id, 1).await;
    assert_eq!(s, StatusCode::OK, "{restored}");
    let doc = &restored["doc"];
    assert_eq!(doc["tabs"][0]["kind"], "sheet", "{restored}");
    assert!(doc["schema"] == 1 || doc["schema"] == 2, "{restored}");
    // The stored document reads back and takes a save.
    let got = get_workbook(&f, id).await;
    let rev = current_rev(&f, id).await;
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&rev.to_string()),
        None,
        got["doc"].clone(),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}
