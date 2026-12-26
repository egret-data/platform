//! G3 B5 — renaming a table or its host sheet keeps every formula pointing at the right thing.
//! DB-gated on `egret_test`.

mod g3_common;

use axum::http::StatusCode;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn set(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

async fn input_at(f: &Fixture, id: Uuid, tab: &str, r: u32, c: u32) -> Option<String> {
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/{tab}/cells/read", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "range": { "r0": r, "c0": c, "r1": r + 1, "c1": c + 1 } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["cells"]
        .as_array()?
        .iter()
        .find(|x| x["r"] == r && x["c"] == c)
        .and_then(|x| x["i"].as_str().map(str::to_string))
}

fn table(name: &str, col: u32) -> Value {
    let mut t = orders_table();
    t["name"] = json!(name);
    t["anchor"] = json!({ "r": 0, "c": col });
    t
}

/// A schema-2 workbook: sheets `s1` (named `host`) and `s2` ("Other"), a table `t1` on `s1`.
async fn workbook(f: &Fixture, host: &str, table_name: &str) -> (Uuid, i64) {
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": host, "kind": "sheet", "objects": [table(table_name, 5)] },
        { "key": "s2", "name": "Other", "kind": "sheet", "objects": [] } ] });
    let (s, created) = create_workbook(f, &f.owner_tok, "Book", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    (id, current_rev(f, id).await)
}

async fn put_doc(f: &Fixture, id: Uuid, doc: Value) -> (StatusCode, Value) {
    let rev = current_rev(f, id).await.to_string();
    let (s, _, b) = put_workbook(f, &f.owner_tok, id, Some(&rev), None, doc).await;
    (s, b)
}

#[tokio::test]
async fn renaming_a_migrated_sheet_leaves_table_references_alone() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Orders", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([set(0, 0, "=SUM(Orders[Amount])"), set(1, 0, "=Orders!A1")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["name"] = json!("Sales");
    let (s, b) = put_doc(&f, id, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        input_at(&f, id, "s1", 0, 0).await.as_deref(),
        Some("=SUM(Orders[Amount])")
    );
    assert_eq!(
        input_at(&f, id, "s1", 1, 0).await.as_deref(),
        Some("=Sales!A1")
    );
}

#[tokio::test]
async fn renaming_a_table_by_op_rewrites_formulas() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Sheet 1", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([
            set(0, 0, "=SUM(Orders[Amount])"),
            set(1, 0, "=\"Orders[Amount]\"")
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    let (s, b) = post_ops_on(
        &f,
        &f.owner_tok,
        id,
        "s2",
        rev,
        json!([set(0, 0, "=Orders[Amount]"), set(1, 0, "=orders[Amount]+1")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // A calculated column reading the table by its name.
    let mut t = table("Orders", 5);
    t["calculated"] = json!([{ "id": "c_d", "name": "Doubled", "formula": "=Orders[Amount]*2" }]);
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_update", "object": t }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();

    let mut renamed = t.clone();
    renamed["name"] = json!("Items");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": renamed }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["reload"], true, "a rewrite asks for a reload: {b}");
    assert_eq!(
        input_at(&f, id, "s1", 0, 0).await.as_deref(),
        Some("=SUM(Items[Amount])")
    );
    assert_eq!(
        input_at(&f, id, "s1", 1, 0).await.as_deref(),
        Some("=\"Orders[Amount]\""),
        "a string literal is text"
    );
    assert_eq!(
        input_at(&f, id, "s2", 0, 0).await.as_deref(),
        Some("=Items[Amount]")
    );
    assert_eq!(
        input_at(&f, id, "s2", 1, 0).await.as_deref(),
        Some("=Items[Amount]+1"),
        "case-insensitive match"
    );
    let doc = get_workbook(&f, id).await["doc"].clone();
    assert_eq!(
        doc["tabs"][0]["objects"][0]["calculated"][0]["formula"],
        "=Items[Amount]*2"
    );
    assert_eq!(doc["tabs"][0]["objects"][0]["name"], "Items");

    // Undo puts the name and every formula back.
    let rev = b["rev"].as_i64().unwrap();
    let (s, u) = post_ops(&f, &f.owner_tok, id, rev, b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{u}");
    assert_eq!(
        input_at(&f, id, "s1", 0, 0).await.as_deref(),
        Some("=SUM(Orders[Amount])")
    );
    assert_eq!(
        input_at(&f, id, "s2", 0, 0).await.as_deref(),
        Some("=Orders[Amount]")
    );
    let doc = get_workbook(&f, id).await["doc"].clone();
    assert_eq!(
        doc["tabs"][0]["objects"][0]["calculated"][0]["formula"],
        "=Orders[Amount]*2"
    );
}

#[tokio::test]
async fn renaming_a_table_that_nothing_uses_does_not_ask_for_a_reload() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Sheet 1", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": table("Items", 5) }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["reload"], false, "{b}");
}

#[tokio::test]
async fn a_table_cannot_take_the_name_of_another_sheet_or_table_by_op() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Sheet 1", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": table("other", 5) }]),
    )
    .await;
    assert!(s.is_client_error(), "{b}");
    assert_eq!(
        get_workbook(&f, id).await["doc"]["tabs"][0]["objects"][0]["name"],
        "Orders"
    );
}

#[tokio::test]
async fn names_with_spaces_and_quotes_rewrite() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Sheet 1", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([set(0, 0, "=SUM(Orders[Amount])")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_update", "object": table("Big orders", 5) }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got = input_at(&f, id, "s1", 0, 0).await.unwrap();
    assert!(
        got.contains("Big orders") && got.contains("[Amount]"),
        "{got}"
    );
    assert!(!got.contains("Orders["), "{got}");
}

#[tokio::test]
async fn a_case_only_table_rename_is_harmless() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Sheet 1", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([set(0, 0, "=SUM(Orders[Amount])")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        b["rev"].as_i64().unwrap(),
        json!([{ "op": "object_update", "object": table("ORDERS", 5) }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got = input_at(&f, id, "s1", 0, 0).await.unwrap();
    assert!(
        got.to_lowercase().starts_with("=sum(orders[amount"),
        "{got}"
    );
}

#[tokio::test]
async fn swapping_two_table_names_in_one_put_rewrites_once() {
    let f = fixture(2).await;
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet",
          "objects": [table("Orders", 5), { "type": "table", "id": "t2", "name": "Items",
              "anchor": { "r": 40, "c": 5 }, "size": { "rows": 5, "cols": 3 },
              "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                          "sql": "SELECT 2" } }] } ] });
    let (s, created) = create_workbook(&f, &f.owner_tok, "Book", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let rev = current_rev(&f, id).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([set(0, 0, "=Orders[A]+Items[B]")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["objects"][0]["name"] = json!("Items");
    doc["tabs"][0]["objects"][1]["name"] = json!("Orders");
    let (s, b) = put_doc(&f, id, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        input_at(&f, id, "s1", 0, 0).await.as_deref(),
        Some("=Items[A]+Orders[B]")
    );
}

#[tokio::test]
async fn renaming_a_schema_1_data_tab_is_unchanged() {
    let f = fixture(1).await;
    let data = minimal_doc()["tabs"][0].clone();
    let doc = doc_with_tabs(vec![
        data,
        json!({ "key": "s1", "name": "Sheet 1", "kind": "sheet" }),
    ]);
    let (s, created) = create_workbook(&f, &f.owner_tok, "Book", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let rev = current_rev(&f, id).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([set(0, 0, "=SUM(Orders[Amount])")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][0]["name"] = json!("Items");
    let (s, b) = put_doc(&f, id, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        input_at(&f, id, "s1", 0, 0).await.as_deref(),
        Some("=SUM(Items[Amount])")
    );
}

#[tokio::test]
async fn a_rename_on_a_stale_rev_is_409_and_rewrites_nothing() {
    let f = fixture(2).await;
    let (id, rev) = workbook(&f, "Sheet 1", "Orders").await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([set(0, 0, "=SUM(Orders[Amount])")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev, // stale: the set above moved the rev on
        json!([{ "op": "object_update", "object": table("Items", 5) }]),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(
        input_at(&f, id, "s1", 0, 0).await.as_deref(),
        Some("=SUM(Orders[Amount])")
    );
    assert_eq!(
        get_workbook(&f, id).await["doc"]["tabs"][0]["objects"][0]["name"],
        "Orders"
    );
}
