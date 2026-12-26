//! G3 B2 — export of a table object of a schema-2 document. DB-gated; a fake streaming engine.

mod export_common;

use axum::http::StatusCode;
use export_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn rows(n: usize) -> Vec<Vec<Value>> {
    (0..n)
        .map(|i| vec![json!(i + 1), json!("EU"), json!(format!("s{}", i + 1))])
        .collect()
}

/// A schema-2 workbook whose sheet `s1` holds the table object `t1` named `name`.
async fn schema_2_workbook(f: &Fixture, name: &str) -> Uuid {
    let wb = f
        .workbook("Sales", vec![Fixture::sheet_tab("s1", "Sheet 1")])
        .await;
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": [
            { "type": "table", "id": "t1", "name": name, "anchor": { "r": 0, "c": 0 },
              "size": { "rows": 15, "cols": 3 }, "source": f.source() } ] } ] });
    sqlx::query(
        "UPDATE sheets.workbook_versions SET doc = $2 \
         WHERE workbook_id = $1 AND version = (SELECT version FROM sheets.workbooks WHERE id = $1)",
    )
    .bind(wb)
    .bind(&doc)
    .execute(&f.db.pool)
    .await
    .expect("store a schema-2 document");
    wb
}

#[tokio::test]
async fn export_of_a_table_object_streams_its_rows() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(3));
    let wb = schema_2_workbook(&f, "Orders").await;
    let id = f
        .start_ok(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab" }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    assert_eq!(done["rows_written"], 3, "{done}");
    let file = f.file(wb, id, &f.a_tok).await;
    assert_eq!(csv_lines(&file.bytes).len(), 4, "header and three rows");

    // A selection inside the table, rows past the end clipped.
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
}

#[tokio::test]
async fn a_table_name_with_a_slash_makes_a_safe_file_name() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows(1));
    let wb = schema_2_workbook(&f, "Q1/Q2 \\ plan").await;
    let id = f
        .start_ok(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab" }),
        )
        .await;
    let done = f.wait(wb, id, &f.a_tok).await;
    let name = done["file_name"].as_str().unwrap_or_default();
    assert!(!name.contains('/') && !name.contains('\\'), "{done}");
    assert!(name.ends_with(".csv"), "{done}");
}

#[tokio::test]
async fn a_host_sheet_key_is_not_a_table_to_export() {
    let f = fixture().await;
    let wb = schema_2_workbook(&f, "Orders").await;
    let r = f
        .start(
            wb,
            "nope",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json());
}
