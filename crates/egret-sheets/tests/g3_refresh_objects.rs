//! G3 B2 — a refresh run sees the table objects of a schema-2 document. DB-gated; a fake engine.

mod common;

use axum::http::StatusCode;
use common::*;
use egret_core::error::Error;
use serde_json::{json, Value};
use uuid::Uuid;

async fn fixture2() -> Fixture {
    fixture_with(|st| {
        st.sheets = egret_sheets::sheet::SheetService {
            doc_schema: 2,
            ..Default::default()
        };
    })
    .await
}

fn table(f: &Fixture, id: &str, name: &str, table: &str, r: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": 0 },
            "size": { "rows": 15, "cols": 2 }, "source": f.table_source(table) })
}

/// Two tables on sheet `s1`, one on `s2`, each over its own source.
async fn schema_2_workbook(f: &Fixture, tables: [&str; 3]) -> Uuid {
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": [
            table(f, "t1", "A", tables[0], 0), table(f, "t2", "B", tables[1], 30) ] },
        { "key": "s2", "name": "Sheet 2", "kind": "sheet", "objects": [
            table(f, "t3", "C", tables[2], 0) ] } ] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
}

async fn stored_pins(f: &Fixture, wb: Uuid) -> Vec<String> {
    let v: Value = sqlx::query_scalar(
        "SELECT point->'pins' FROM sheets.refresh_policies WHERE workbook_id = $1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .expect("a stored point");
    v.as_object().unwrap().keys().cloned().collect()
}

#[tokio::test]
async fn refresh_run_pins_every_table_object() {
    let f = fixture2().await;
    let wb = schema_2_workbook(&f, ["orders_a", "orders_b", "orders_c"]).await;
    f.set_manual(wb).await;
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(status["state"], json!("ok"), "{status}");
    let pins = stored_pins(&f, wb).await;
    assert_eq!(pins.len(), 3, "{pins:?}");
    for t in ["orders_a", "orders_b", "orders_c"] {
        assert!(pins.iter().any(|k| k.ends_with(t)), "{t} in {pins:?}");
    }
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).expect("audit");
    assert_eq!(d["tabs"], json!(3), "three tables were counted");
}

#[tokio::test]
async fn a_failed_table_is_named_in_the_status() {
    let f = fixture2().await;
    let wb = schema_2_workbook(&f, ["orders_a", "orders_gone", "orders_c"]).await;
    f.set_manual(wb).await;
    *f.engine.fail_count.lock().unwrap() =
        Some(("orders_gone".into(), Error::NotFound("x".into())));
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(status["state"], json!("failed"), "{status}");
    let keys: Vec<&str> = status["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        vec!["t2"],
        "the object id, not the host key: {status}"
    );
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).expect("audit");
    assert_eq!(d["failed_tabs"], json!(["t2"]));
}

#[tokio::test]
async fn a_schema_1_data_tab_refreshes_as_before() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders_a"), ("t2", "orders_b")]).await;
    f.set_manual(wb).await;
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(stored_pins(&f, wb).await.len(), 2);
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).unwrap();
    assert_eq!(d["tabs"], json!(2));
}

#[tokio::test]
async fn a_document_with_only_a_sheet_and_no_tables_counts_zero() {
    let f = fixture2().await;
    let doc = json!({ "schema": 2, "active_tab": "s1",
        "tabs": [{ "key": "s1", "name": "S", "kind": "sheet", "objects": [] }] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": "empty", "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
    f.set_manual(wb).await;
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).unwrap();
    assert_eq!(d["tabs"], json!(0));
}

#[tokio::test]
async fn two_tables_over_one_source_make_one_pin() {
    let f = fixture2().await;
    let wb = schema_2_workbook(&f, ["orders_a", "orders_a", "orders_c"]).await;
    f.set_manual(wb).await;
    f.drain_audit().await;
    let (s, status) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{status}");
    assert_eq!(stored_pins(&f, wb).await.len(), 2);
    let d = sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).unwrap();
    assert_eq!(d["tabs"], json!(3));
}
