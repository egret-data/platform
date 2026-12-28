//! Turning `sheets.doc_schema = 2` on, the way back, and servers of both settings at once over
//! one database: when a workbook moves to schema 2, who moves it, and what nobody loses.
//! DB-gated on `egret_test`.

mod g3_common;

use axum::http::StatusCode;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

/// A sheet `s1` and the data tab `t1`, stored by a server at schema 1.
fn sheet_and_data_doc() -> Value {
    let mut doc = minimal_doc();
    let tabs = doc["tabs"].as_array_mut().unwrap();
    tabs.insert(
        0,
        json!({ "key": "s1", "name": "Sheet 1", "kind": "sheet" }),
    );
    doc
}

async fn stored_at_1(f: &Fixture) -> (Uuid, i64) {
    let (s, b) = create_workbook(f, &f.owner_tok, "Before", sheet_and_data_doc()).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = Uuid::parse_str(b["id"].as_str().unwrap()).unwrap();
    grant_object(&f.db, id, f.editor, "ws_editor").await;
    grant_object(&f.db, id, f.viewer, "ws_viewer").await;
    (id, current_rev(f, id).await)
}

/// The document of the last version as it is in the database.
async fn stored(f: &Fixture, id: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT doc FROM sheets.workbook_versions WHERE workbook_id = $1 \
         ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&f.db.pool)
    .await
    .expect("stored document")
}

async fn read_as(f: &Fixture, token: &str, id: Uuid) -> Value {
    let (s, _, b) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(token),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

fn typed(text: &str) -> Value {
    json!([{ "op": "set", "r": 0, "c": 0, "input": text }])
}

#[tokio::test]
async fn reading_moves_nothing_and_the_first_save_of_an_editor_does() {
    let mut f = fixture(1).await;
    let (id, rev) = stored_at_1(&f).await;
    let before = stored(&f, id).await;
    f.switch(2);
    for token in [&f.viewer_tok, &f.editor_tok, &f.owner_tok] {
        assert_eq!(read_as(&f, token, id).await["doc"]["schema"], 2);
    }
    let (s, _) = post_ops(&f, &f.viewer_tok, id, rev, typed("no")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(stored(&f, id).await, before, "reading stores nothing");
    assert_eq!(current_rev(&f, id).await, rev);

    let (s, b) = post_ops(&f, &f.editor_tok, id, rev, typed("yes")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let after = stored(&f, id).await;
    assert_eq!(after["schema"], 2);
    assert_eq!(after["tabs"][0]["key"], "s1", "the sheet kept its key");
    assert_eq!(
        after["tabs"][1]["objects"][0]["id"], "t1",
        "and so did the table"
    );
}

/// A browser tab from before the switch holds the schema-1 document. What it saves is taken when
/// nobody saved since, and refused, with nothing stored, when somebody did.
#[tokio::test]
async fn a_schema_1_body_from_an_old_tab_saves_or_conflicts_and_drops_nothing() {
    let mut f = fixture(1).await;
    let (id, rev) = stored_at_1(&f).await;
    f.switch(2);
    let mut old_tab = sheet_and_data_doc();
    old_tab["tabs"][1]["sort"] = json!([{ "column": "id", "dir": "desc" }]);
    let at = rev.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&at), None, old_tab.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["doc"]["schema"], 2);
    assert_eq!(b["doc"]["tabs"][1]["objects"][0]["sort"][0]["column"], "id");

    // Somebody adds a table; the old tab saves once more over the revision it knows.
    let rev = current_rev(&f, id).await;
    let mut table = orders_table();
    table["id"] = json!("t9");
    table["name"] = json!("More");
    let (s, b) = post_ops(
        &f,
        &f.editor_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": table }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let before = stored(&f, id).await;
    let at = rev.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&at), None, old_tab).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "version_conflict", "{b}");
    assert_eq!(stored(&f, id).await, before);
}

/// A rolling update: one server at 1 and one at 2 over the same database. The one at 1 refuses
/// what it cannot keep and stores nothing; what the one at 2 stored, both can read and edit.
#[tokio::test]
async fn servers_at_1_and_2_over_one_database_lose_nothing() {
    let mut f = fixture(1).await;
    let (id, rev) = stored_at_1(&f).await;
    let before = stored(&f, id).await;
    f.switch(2);
    let read_at_2 = get_workbook(&f, id).await["doc"].clone();
    let host = read_at_2["tabs"][1]["key"].as_str().unwrap().to_string();

    // Read at 2, saved at 1: refused with a reason, not taken in part.
    f.switch(1);
    let at = rev.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&at), None, read_at_2.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "doc_schema", "{b}");
    let (s, b) = post_ops_on(&f, &f.owner_tok, id, &host, rev, typed("x")).await;
    assert!(s.is_client_error(), "{s} {b}");
    assert_eq!(stored(&f, id).await, before);
    // A cell of a sheet both servers know is saved by either.
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, typed("at 1")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(stored(&f, id).await["schema"], 1, "still schema 1");

    f.switch(2);
    let rev = current_rev(&f, id).await;
    let (s, b) = post_ops_on(&f, &f.owner_tok, id, &host, rev, typed("at 2")).await;
    assert!(
        s == StatusCode::OK || b["code"] == "object_overlap",
        "{s} {b}"
    );
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, typed("at 2")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    f.switch(1);
    let rev = current_rev(&f, id).await;
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, typed("at 1 again")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let last = stored(&f, id).await;
    assert_eq!(last["schema"], 2);
    assert_eq!(last["tabs"][1]["objects"][0]["id"], "t1");
}

/// The way back for one workbook: a version from before the switch, restored while the server is
/// at 1, is schema 1 again. The versions made since stay in the history.
#[tokio::test]
async fn a_version_from_before_the_switch_brings_schema_1_back() {
    let mut f = fixture(1).await;
    let (id, rev) = stored_at_1(&f).await;
    let v1 = stored(&f, id).await;
    f.switch(2);
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": {
            "type": "table", "id": "t9", "name": "More", "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 15, "cols": 6 }, "source": table_source() } }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let kept = version_rows(&f, id).await;
    f.switch(1);
    let (s, b) = restore(&f, &f.owner_tok, id, 1).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["doc"]["schema"], 1);
    assert_eq!(stored(&f, id).await, v1, "exactly as it was");
    assert_eq!(version_rows(&f, id).await, kept + 1, "nothing is removed");
    // And it is edited as before.
    let rev = current_rev(&f, id).await;
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, typed("on")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(stored(&f, id).await["schema"], 1);
}
