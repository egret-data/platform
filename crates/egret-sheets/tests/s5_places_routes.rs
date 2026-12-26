//! S5 B6: comments follow their cells through the routes (spec
//! 2026-12-25-r5-sheets-s5-collaboration-design.md §7.1, §7.5). DB-gated. The pure shift is in
//! `s5_places.rs`; here: the write's transaction, the inverse, PUT, restore and pruning.

mod common;
mod s5_common;

use std::time::Instant;

use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

use common::{fixture_with, Fixture};
use s5_common::*;

type At = (String, Option<i32>, Option<i32>, Option<String>);
type Row = (Uuid, String, Option<i32>, Option<i32>, Option<String>);

async fn fx() -> Fixture {
    fixture_with(|st| st.sheets.doc_schema = 2).await
}

fn rng(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

fn table(f: &Fixture, id: &str, r: u32, c: u32, source: &str) -> Value {
    json!({ "type": "table", "id": id, "name": format!("T {id}"), "anchor": { "r": r, "c": c },
            "size": { "rows": 2, "cols": 2 }, "source": f.table_source(source),
            "columns": [{ "id": "amount", "label": "Amount", "hidden": false, "width": 120,
                          "format": { "kind": "general" } }] })
}

/// Ops on `tab` with the current ETag and `extra` headers.
async fn ops_as(
    f: &Fixture,
    wb: Uuid,
    tab: &str,
    tok: &str,
    extra: &[(&str, &str)],
    list: Value,
) -> (StatusCode, Value) {
    let (_, etag) = get_wb(f, wb, &f.owner_tok).await;
    ops_etag(f, wb, tab, tok, &etag, extra, list).await
}

async fn ops_etag(
    f: &Fixture,
    wb: Uuid,
    tab: &str,
    tok: &str,
    etag: &str,
    extra: &[(&str, &str)],
    list: Value,
) -> (StatusCode, Value) {
    let mut h = vec![("if-match", etag)];
    h.extend(extra.iter().copied());
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/{tab}/cells"),
            tok,
            &h,
            Some(json!({ "ops": list })),
        )
        .await;
    (s, v)
}

async fn ops(f: &Fixture, wb: Uuid, list: Value) -> Value {
    let (s, v) = ops_as(f, wb, "s1", &f.owner_tok, &[], list).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

async fn put_doc(f: &Fixture, wb: Uuid, doc: Value) -> (StatusCode, Value) {
    let (cur, etag) = get_wb(f, wb, &f.owner_tok).await;
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            &f.owner_tok,
            &[("if-match", etag.as_str())],
            Some(json!({ "name": cur["name"], "doc": doc })),
        )
        .await;
    (s, v)
}

async fn doc_of(f: &Fixture, wb: Uuid) -> Value {
    get_wb(f, wb, &f.owner_tok).await.0["doc"].clone()
}

/// A new thread by the owner; its id.
async fn thread_at(f: &Fixture, wb: Uuid, anchor: Value) -> Uuid {
    let (s, v) = post(f, wb, anchor).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
}

async fn post(f: &Fixture, wb: Uuid, anchor: Value) -> (StatusCode, Value) {
    let rev = revs(f, wb).await.0;
    f.call(
        "POST",
        &format!("/{wb}/comments"),
        &f.owner_tok,
        Some(json!({ "rev": rev, "anchor": anchor, "body": "hi", "mentions": [] })),
    )
    .await
}

fn cell(tab: &str, r: u32, c: u32) -> Value {
    json!({ "kind": "cell", "tab": tab, "r": r, "c": c })
}

fn row(tab: &str, r: u32) -> Value {
    json!({ "kind": "row", "tab": tab, "r": r })
}

async fn place(f: &Fixture, th: Uuid) -> At {
    sqlx::query_as("SELECT tab, r, c, detached FROM sheets.comment_threads WHERE id = $1")
        .bind(th)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

fn on(tab: &str, r: i32, c: Option<i32>) -> At {
    (tab.into(), Some(r), c, None)
}

fn off(tab: &str, r: i32, c: Option<i32>, why: &str) -> At {
    (tab.into(), Some(r), c, Some(why.into()))
}

async fn places_of(f: &Fixture, wb: Uuid) -> Vec<(Uuid, At)> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, tab, r, c, detached FROM sheets.comment_threads \
          WHERE workbook_id = $1 ORDER BY id",
    )
    .bind(wb)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(id, t, r, c, d)| (id, (t, r, c, d)))
        .collect()
}

/// A workbook with sheet tabs `s1` and `s2`.
async fn two_tabs(f: &Fixture) -> Uuid {
    let wb = sheet_workbook(f).await;
    let mut doc = doc_of(f, wb).await;
    doc["tabs"]
        .as_array_mut()
        .unwrap()
        .push(sheet_tab("s2", "Sheet 2"));
    let (s, v) = put_doc(f, wb, doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    wb
}

fn attach(tab: &str, items: Value) -> Value {
    json!({ "op": "comment_attach", "tab": tab, "items": items })
}

// ── undo and redo through the returned inverse ──────────────────────────────────────────────

#[tokio::test]
async fn insert_then_undo_restores_places() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let a = thread_at(&f, wb, cell("s1", 5, 2)).await;
    let b = thread_at(&f, wb, row("s1", 7)).await;
    let c = thread_at(&f, wb, cell("s1", 1, 1)).await;
    let done = ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 3, "count": 2 }]),
    )
    .await;
    assert_eq!(place(&f, a).await, on("s1", 7, Some(2)));
    assert_eq!(place(&f, b).await, on("s1", 9, None));
    assert_eq!(place(&f, c).await, on("s1", 1, Some(1)), "above: stays");
    let inv = done["inverse"].as_array().unwrap();
    assert_eq!(inv.last().unwrap()["op"], "comment_attach", "{done}");
    let undone = ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(place(&f, a).await, on("s1", 5, Some(2)));
    assert_eq!(place(&f, b).await, on("s1", 7, None));
    assert_eq!(place(&f, c).await, on("s1", 1, Some(1)));
    // Redo: the undo's inverse.
    ops(&f, wb, undone["inverse"].clone()).await;
    assert_eq!(place(&f, a).await, on("s1", 7, Some(2)));
    assert_eq!(place(&f, b).await, on("s1", 9, None));
}

#[tokio::test]
async fn delete_then_undo_reattaches() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let gone = thread_at(&f, wb, cell("s1", 4, 0)).await;
    let below = thread_at(&f, wb, cell("s1", 8, 3)).await;
    let col = thread_at(&f, wb, cell("s1", 0, 6)).await;
    let done = ops(
        &f,
        wb,
        json!([
            { "op": "delete_rows", "at": 3, "count": 2 },
            { "op": "delete_cols", "at": 6, "count": 1 },
        ]),
    )
    .await;
    assert_eq!(place(&f, gone).await, off("s1", 4, Some(0), "line_deleted"));
    assert_eq!(place(&f, below).await, on("s1", 6, Some(3)));
    assert_eq!(place(&f, col).await, off("s1", 0, Some(6), "line_deleted"));
    let undone = ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(place(&f, gone).await, on("s1", 4, Some(0)));
    assert_eq!(place(&f, below).await, on("s1", 8, Some(3)));
    assert_eq!(place(&f, col).await, on("s1", 0, Some(6)));
    ops(&f, wb, undone["inverse"].clone()).await;
    assert_eq!(place(&f, gone).await, off("s1", 4, Some(0), "line_deleted"));
    assert_eq!(place(&f, below).await, on("s1", 6, Some(3)));
}

#[tokio::test]
async fn a_thread_made_between_do_and_undo_follows_its_cell() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let old = thread_at(&f, wb, cell("s1", 2, 2)).await;
    let done = ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 0, "count": 1 }]),
    )
    .await;
    let new = thread_at(&f, wb, cell("s1", 5, 5)).await;
    ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(place(&f, old).await, on("s1", 2, Some(2)));
    assert_eq!(
        place(&f, new).await,
        on("s1", 4, Some(5)),
        "moved up with its row"
    );
}

#[tokio::test]
async fn merge_and_move_undo_restore_threads() {
    let f = fx().await;
    let wb = two_tabs(&f).await;
    let hidden = thread_at(&f, wb, cell("s1", 1, 1)).await;
    let carried = thread_at(&f, wb, cell("s1", 6, 0)).await;
    let hit = thread_at(&f, wb, cell("s2", 0, 0)).await;
    let done = ops(
        &f,
        wb,
        json!([
            { "op": "merge", "range": rng(0, 0, 1, 1), "mode": "all" },
            { "op": "set", "r": 6, "c": 0, "input": "x" },
            { "op": "move", "tab": "s2", "src": { "tab": "s1", "range": rng(6, 0, 6, 0) },
              "dst": { "r": 0, "c": 0 } },
        ]),
    )
    .await;
    assert_eq!(
        place(&f, hidden).await,
        on("s1", 0, Some(0)),
        "to the merge's top-left"
    );
    assert_eq!(place(&f, carried).await, on("s2", 0, Some(0)));
    assert_eq!(place(&f, hit).await, off("s2", 0, Some(0), "overwritten"));
    ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(place(&f, hidden).await, on("s1", 1, Some(1)));
    assert_eq!(place(&f, carried).await, on("s1", 6, Some(0)));
    assert_eq!(place(&f, hit).await, on("s2", 0, Some(0)));
}

/// One insert moves a comment, a merge and a table anchor together; one undo puts all three
/// back.
#[tokio::test]
async fn one_insert_moves_a_comment_a_merge_and_a_table_and_one_undo_restores_them() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    ops(
        &f,
        wb,
        json!([
            { "op": "merge", "range": rng(0, 0, 1, 1), "mode": "all" },
            { "op": "object_insert", "object": table(&f, "t1", 5, 3, "orders") },
        ]),
    )
    .await;
    let th = thread_at(&f, wb, cell("s1", 3, 0)).await;
    let done = ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 0, "count": 2 }]),
    )
    .await;
    assert_eq!(
        done["merges"][0]["ranges"],
        json!([rng(2, 0, 3, 1)]),
        "{done}"
    );
    let anchor = |d: Value| d["tabs"][0]["objects"][0]["anchor"].clone();
    assert_eq!(anchor(doc_of(&f, wb).await), json!({ "r": 7, "c": 3 }));
    assert_eq!(place(&f, th).await, on("s1", 5, Some(0)));
    let undone = ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(
        undone["merges"][0]["ranges"],
        json!([rng(0, 0, 1, 1)]),
        "{undone}"
    );
    assert_eq!(anchor(doc_of(&f, wb).await), json!({ "r": 5, "c": 3 }));
    assert_eq!(place(&f, th).await, on("s1", 3, Some(0)));
}

// ── comment_attach from a client ────────────────────────────────────────────────────────────

#[tokio::test]
async fn comment_attach_ignores_foreign_and_deleted_threads_and_checks_the_sheet() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let mine = thread_at(&f, wb, cell("s1", 1, 1)).await;
    let foreign = thread_at(&f, other, cell("s1", 1, 1)).await;
    let deleted = thread_at(&f, wb, cell("s1", 2, 2)).await;
    sqlx::query("DELETE FROM sheets.comment_threads WHERE id = $1")
        .bind(deleted)
        .execute(&f.db.pool)
        .await
        .unwrap();
    ops(
        &f,
        wb,
        json!([attach(
            "s1",
            json!([
                { "thread": mine, "r": 9, "c": 9 },
                { "thread": foreign, "r": 9, "c": 9 },
                { "thread": deleted, "r": 9, "c": 9 },
            ])
        )]),
    )
    .await;
    assert_eq!(place(&f, mine).await, on("s1", 9, Some(9)));
    assert_eq!(
        place(&f, foreign).await,
        on("s1", 1, Some(1)),
        "another workbook's: untouched"
    );
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sheets.comment_threads WHERE id = $1")
        .bind(deleted)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "a deleted thread does not come back");

    let before = places_of(&f, wb).await;
    let outside = [
        json!([{ "thread": mine, "r": 100_000, "c": 0 }]),
        json!([{ "thread": mine, "r": 0, "c": 702 }]),
    ];
    for items in outside {
        let (s, v) = ops_as(
            &f,
            wb,
            "s1",
            &f.owner_tok,
            &[],
            json!([attach("s1", items)]),
        )
        .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_op")),
            "{v}"
        );
    }
    let many: Vec<Value> = (0..1001)
        .map(|i| json!({ "thread": Uuid::new_v4(), "r": i, "c": 0 }))
        .collect();
    let (s, v) = ops_as(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([attach("s1", json!(many))]),
    )
    .await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_op")),
        "{v}"
    );
    let thousand: Vec<Value> = (0..1000)
        .map(|i| json!({ "thread": Uuid::new_v4(), "r": i, "c": 0 }))
        .collect();
    let (s, v) = ops_as(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([attach("s1", json!(thousand))]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "1,000 items pass: {v}");
    assert_eq!(places_of(&f, wb).await, before);
}

#[tokio::test]
async fn comment_attach_needs_what_every_op_needs() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let th = thread_at(&f, wb, cell("s1", 1, 1)).await;
    let list = json!([attach("s1", json!([{ "thread": th, "r": 9, "c": 9 }]))]);
    // A reader cannot send ops.
    let (s, v) = ops_as(&f, wb, "s1", &f.viewer_tok, &[], list.clone()).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s} {v}"
    );
    // Someone else holds control.
    take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    let (s, v) = ops_as(&f, wb, "s1", &f.owner_tok, &[], list).await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("edit_locked")),
        "{v}"
    );
    assert_eq!(place(&f, th).await, on("s1", 1, Some(1)));
}

// ── refused and replayed writes ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn refused_ops_leave_every_place_unchanged() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    ops(
        &f,
        wb,
        json!([{ "op": "object_insert", "object": table(&f, "t1", 20, 0, "orders") }]),
    )
    .await;
    thread_at(&f, wb, cell("s1", 5, 2)).await;
    thread_at(&f, wb, row("s1", 6)).await;
    let before = places_of(&f, wb).await;
    let insert = json!([{ "op": "insert_rows", "at": 0, "count": 3 }]);

    // version_conflict: a stale ETag.
    let (_, stale) = get_wb(&f, wb, &f.owner_tok).await;
    ops(
        &f,
        wb,
        json!([{ "op": "set", "r": 0, "c": 9, "input": "1" }]),
    )
    .await;
    let (s, v) = ops_etag(&f, wb, "s1", &f.owner_tok, &stale, &[], insert.clone()).await;
    assert_eq!(v["code"], "version_conflict", "{s} {v}");
    assert_eq!(places_of(&f, wb).await, before, "version_conflict");

    // object_overlap: the insert, then a cell write into the table, in one request.
    let (s, v) = ops_as(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([
            { "op": "insert_rows", "at": 0, "count": 3 },
            { "op": "set", "r": 24, "c": 0, "input": "x" },
        ]),
    )
    .await;
    assert_eq!(v["code"], "object_overlap", "{s} {v}");
    assert_eq!(places_of(&f, wb).await, before, "object_overlap");

    // edit_locked: someone else holds control.
    take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    let (s, v) = ops_as(&f, wb, "s1", &f.owner_tok, &[], insert).await;
    assert_eq!(v["code"], "edit_locked", "{s} {v}");
    assert_eq!(places_of(&f, wb).await, before, "edit_locked");
}

/// The places are written in the write's transaction: when writing them fails, the cells and
/// the version roll back with them.
#[tokio::test]
async fn a_failed_place_write_rolls_the_whole_write_back() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let th = thread_at(&f, wb, cell("s1", 5, 2)).await;
    // Each test process has its own database clone: from now on refuse every place write.
    sqlx::query(
        "CREATE FUNCTION sheets.b6_refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$BEGIN RAISE EXCEPTION 'b6 refuse'; END$$",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER b6_refuse BEFORE INSERT OR UPDATE ON sheets.comment_places \
         FOR EACH ROW EXECUTE FUNCTION sheets.b6_refuse()",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    let state = |f: &Fixture| {
        let pool = f.db.pool.clone();
        async move {
            let row: (i64, i64) = sqlx::query_as(
                "SELECT (SELECT rev FROM sheets.workbooks WHERE id = $1)::bigint, \
                        (SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1)",
            )
            .bind(wb)
            .fetch_one(&pool)
            .await
            .unwrap();
            row
        }
    };
    let before = (state(&f).await, doc_of(&f, wb).await);
    let (s, v) = ops_as(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([{ "op": "set", "r": 0, "c": 0, "input": "x" },
               { "op": "insert_rows", "at": 0, "count": 2 }]),
    )
    .await;
    assert!(s.is_server_error(), "{s} {v}");
    let after = (state(&f).await, doc_of(&f, wb).await);
    assert_eq!(after, before, "nothing of the write stayed");
    assert_eq!(place(&f, th).await, on("s1", 5, Some(2)));
}

#[tokio::test]
async fn a_replayed_write_does_not_shift_twice() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let th = thread_at(&f, wb, cell("s1", 5, 2)).await;
    let (_, etag) = get_wb(&f, wb, &f.owner_tok).await;
    let id = Uuid::new_v4().to_string();
    let insert = json!([{ "op": "insert_rows", "at": 0, "count": 2 }]);
    let h = [(WRITE, id.as_str())];
    let (s, v) = ops_etag(&f, wb, "s1", &f.owner_tok, &etag, &h, insert.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, on("s1", 7, Some(2)));
    let (s, v) = ops_etag(&f, wb, "s1", &f.owner_tok, &etag, &h, insert).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["details"]["applied"], true, "{v}");
    assert_eq!(place(&f, th).await, on("s1", 7, Some(2)), "shifted once");
}

// ── PUT: tabs and tables removed and back ───────────────────────────────────────────────────

fn without(doc: &Value, key: &str) -> Value {
    let mut d = doc.clone();
    d["tabs"]
        .as_array_mut()
        .unwrap()
        .retain(|t| t["key"] != key);
    d["active_tab"] = json!("s1");
    d
}

fn tab_of(doc: &Value, key: &str) -> Value {
    doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == key)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn put_tab_removed_detaches_and_only_the_same_content_attaches_again() {
    let f = fx().await;
    let wb = two_tabs(&f).await;
    ops(
        &f,
        wb,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "one" }]),
    )
    .await;
    let (s, v) = ops_as(
        &f,
        wb,
        "s2",
        &f.owner_tok,
        &[],
        json!([{ "op": "set", "r": 0, "c": 0, "input": "two" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let th = thread_at(&f, wb, cell("s2", 3, 3)).await;
    let full = doc_of(&f, wb).await;
    let s2 = tab_of(&full, "s2");

    let (s, v) = put_doc(&f, wb, without(&full, "s2")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, off("s2", 3, Some(3), "tab_deleted"));

    // Same key, other content (keys are reused): stays detached.
    let mut other = without(&full, "s2");
    let mut s2_other = s2.clone();
    s2_other["content"] = tab_of(&full, "s1")["content"].clone();
    other["tabs"].as_array_mut().unwrap().push(s2_other);
    let (s, v) = put_doc(&f, wb, other).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, off("s2", 3, Some(3), "tab_deleted"));
    let (s, v) = put_doc(&f, wb, without(&full, "s2")).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // Same key, same content: attached again.
    let (s, v) = put_doc(&f, wb, full).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, on("s2", 3, Some(3)));
}

async fn table_row_thread(f: &Fixture, wb: Uuid, object: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, row_key, created_by) \
         VALUES ($1, $2, 'table_row', $3, '{\"columns\":[\"id\"],\"values\":[\"1\"]}', $4)",
    )
    .bind(id)
    .bind(wb)
    .bind(object)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn a_removed_table_detaches_its_row_threads_and_only_the_same_source_attaches_them() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    ops(
        &f,
        wb,
        json!([{ "op": "object_insert", "object": table(&f, "t1", 0, 0, "orders") }]),
    )
    .await;
    let th = table_row_thread(&f, wb, "t1").await;
    let with = doc_of(&f, wb).await;
    let mut bare = with.clone();
    bare["tabs"][0].as_object_mut().unwrap().remove("objects");

    // Object op: delete, then its undo.
    let done = ops(&f, wb, json!([{ "op": "object_delete", "id": "t1" }])).await;
    let gone: At = ("t1".into(), None, None, Some("tab_deleted".into()));
    assert_eq!(place(&f, th).await, gone);
    ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(place(&f, th).await, ("t1".into(), None, None, None));

    // PUT: removed, back with another source (same id), back with the same source.
    let (s, v) = put_doc(&f, wb, bare.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, gone);
    let mut other = with.clone();
    other["tabs"][0]["objects"][0]["source"] = f.table_source("customers");
    let (s, v) = put_doc(&f, wb, other).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, gone, "another source");
    let (s, v) = put_doc(&f, wb, bare).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = put_doc(&f, wb, with).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(place(&f, th).await, ("t1".into(), None, None, None));
}

// ── versions: restore and pruning ───────────────────────────────────────────────────────────

async fn restore(f: &Fixture, wb: Uuid, v: i64) {
    let (s, b) = f
        .call(
            "POST",
            &format!("/{wb}/versions/{v}/restore"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "restore v{v}: {b}");
}

#[tokio::test]
async fn restoring_a_version_puts_threads_where_they_were_then() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let th = thread_at(&f, wb, cell("s1", 5, 2)).await;
    let v0 = revs(&f, wb).await.1;
    ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 0, "count": 3 }]),
    )
    .await;
    assert_eq!(place(&f, th).await, on("s1", 8, Some(2)));
    // Made after v0: one on s1 (in the restored document), one on a new tab s2 (not).
    let stays = thread_at(&f, wb, cell("s1", 9, 9)).await;
    let mut doc = doc_of(&f, wb).await;
    doc["tabs"]
        .as_array_mut()
        .unwrap()
        .push(sheet_tab("s2", "Sheet 2"));
    let (s, v) = put_doc(&f, wb, doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let lost = thread_at(&f, wb, cell("s2", 1, 1)).await;

    restore(&f, wb, v0).await;
    assert_eq!(place(&f, th).await, on("s1", 5, Some(2)));
    assert_eq!(place(&f, stays).await, on("s1", 9, Some(9)));
    assert_eq!(place(&f, lost).await, off("s2", 1, Some(1), "restored"));
}

#[tokio::test]
async fn pruning_to_200_versions_keeps_the_place_still_needed() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let th = thread_at(&f, wb, cell("s1", 5, 2)).await;
    ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 0, "count": 1 }]),
    )
    .await;
    let v = revs(&f, wb).await.1;
    // Many versions since, by somebody else and long ago, so none coalesces.
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, label, created_at) \
         SELECT workbook_id, g, doc, $3, NULL, now() - interval '1 day' \
           FROM sheets.workbook_versions, generate_series($2 + 1, $2 + 210) g \
          WHERE workbook_id = $1 AND version = $2",
    )
    .bind(wb)
    .bind(v)
    .bind(f.editor)
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE sheets.workbooks SET version = $2 + 210 WHERE id = $1")
        .bind(wb)
        .bind(v)
        .execute(&f.db.pool)
        .await
        .unwrap();
    ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 0, "count": 1 }]),
    )
    .await;
    let newest = revs(&f, wb).await.1;
    let oldest_kept = newest - 199;
    let kept: Vec<i64> = sqlx::query_scalar(
        "SELECT from_version FROM sheets.comment_places WHERE thread_id = $1 ORDER BY 1",
    )
    .bind(th)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        kept,
        vec![v, newest],
        "the place of v is the one of {oldest_kept}"
    );
    restore(&f, wb, oldest_kept).await;
    assert_eq!(place(&f, th).await, on("s1", 6, Some(2)));
}

// ── where a new thread may go ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_new_thread_in_a_merge_goes_to_its_top_left_and_none_goes_under_a_table() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    ops(
        &f,
        wb,
        json!([
            { "op": "merge", "range": rng(0, 0, 1, 1), "mode": "all" },
            { "op": "object_insert", "object": table(&f, "t1", 10, 3, "orders") },
        ]),
    )
    .await;
    let th = thread_at(&f, wb, cell("s1", 1, 1)).await;
    assert_eq!(place(&f, th).await, on("s1", 0, Some(0)));
    for anchor in [cell("s1", 10, 3), cell("s1", 13, 4), row("s1", 12)] {
        let (s, v) = post(&f, wb, anchor.clone()).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_input")),
            "{anchor}: {v}"
        );
    }
    // Next to it is fine.
    thread_at(&f, wb, cell("s1", 10, 5)).await;
    thread_at(&f, wb, row("s1", 14)).await;
}

// ── connected tables (G3) ───────────────────────────────────────────────────────────────────

fn insert_auto(f: &Fixture, id: &str, r: u32, c: u32) -> Value {
    let mut t = table(f, id, r, c, "orders");
    t["size"]["cols"] = json!(1);
    json!({ "op": "object_insert", "object": t, "auto_cols": true })
}

#[tokio::test]
async fn rows_above_a_table_move_it_and_the_comments_beside_it_and_undo_restores_both() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    ops(&f, wb, json!([insert_auto(&f, "t1", 5, 0)])).await;
    let anchor = |d: Value| d["tabs"][0]["objects"][0]["anchor"].clone();
    let beside = thread_at(&f, wb, cell("s1", 6, 4)).await;
    let line = thread_at(&f, wb, row("s1", 12)).await;
    let above = thread_at(&f, wb, cell("s1", 1, 0)).await;
    let done = ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 5, "count": 3 }]),
    )
    .await;
    assert_eq!(anchor(doc_of(&f, wb).await), json!({ "r": 8, "c": 0 }));
    assert_eq!(place(&f, beside).await, on("s1", 9, Some(4)));
    assert_eq!(place(&f, line).await, on("s1", 15, None));
    assert_eq!(place(&f, above).await, on("s1", 1, Some(0)));
    let undone = ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(anchor(doc_of(&f, wb).await), json!({ "r": 5, "c": 0 }));
    assert_eq!(place(&f, beside).await, on("s1", 6, Some(4)));
    assert_eq!(place(&f, line).await, on("s1", 12, None));
    ops(&f, wb, undone["inverse"].clone()).await;
    assert_eq!(anchor(doc_of(&f, wb).await), json!({ "r": 8, "c": 0 }));
    assert_eq!(place(&f, beside).await, on("s1", 9, Some(4)), "redo");
}

/// A comment on an empty cell stays on that cell while a table lies over it, and is there again
/// when the table goes. The width comes from the server (`auto_cols`), so it is the second
/// column of the table that covers the second comment.
#[tokio::test]
async fn a_table_placed_over_a_commented_cell_keeps_the_comment_on_its_cell() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    let under = thread_at(&f, wb, cell("s1", 4, 2)).await;
    let widened = thread_at(&f, wb, cell("s1", 5, 3)).await;
    let before = places_of(&f, wb).await;
    let done = ops(&f, wb, json!([insert_auto(&f, "t1", 4, 2)])).await;
    assert_eq!(
        done["objects"][0]["objects"][0]["size"]["cols"], 2,
        "{done}"
    );
    assert_eq!(places_of(&f, wb).await, before);
    // Rows above it: the table and the comments under it stay together.
    let moved = ops(
        &f,
        wb,
        json!([{ "op": "insert_rows", "at": 0, "count": 2 }]),
    )
    .await;
    assert_eq!(place(&f, under).await, on("s1", 6, Some(2)));
    assert_eq!(place(&f, widened).await, on("s1", 7, Some(3)));
    ops(&f, wb, moved["inverse"].clone()).await;
    assert_eq!(places_of(&f, wb).await, before);
    // Undo the table itself, and redo it.
    let undone = ops(&f, wb, done["inverse"].clone()).await;
    assert!(doc_of(&f, wb).await["tabs"][0]["objects"]
        .as_array()
        .is_none_or(Vec::is_empty));
    assert_eq!(places_of(&f, wb).await, before);
    ops(&f, wb, undone["inverse"].clone()).await;
    assert_eq!(places_of(&f, wb).await, before);
}

#[tokio::test]
async fn styling_a_table_and_a_merge_refused_by_it_leave_every_comment() {
    let f = fx().await;
    let wb = sheet_workbook(&f).await;
    ops(&f, wb, json!([insert_auto(&f, "t1", 5, 0)])).await;
    thread_at(&f, wb, cell("s1", 5, 3)).await;
    thread_at(&f, wb, row("s1", 9)).await;
    let before = places_of(&f, wb).await;
    let mut styled = table(&f, "t1", 5, 0, "orders");
    styled["styles"] = json!({ "header": { "b": true, "fill": "#fde68a" } });
    let done = ops(&f, wb, json!([{ "op": "object_update", "object": styled }])).await;
    assert_eq!(places_of(&f, wb).await, before);
    ops(&f, wb, done["inverse"].clone()).await;
    assert_eq!(places_of(&f, wb).await, before);
    // The merge would take the comment at (5, 3) to (5, 1): it cuts the table, so nothing moves.
    let (s, v) = ops_as(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([{ "op": "merge", "range": rng(5, 1, 5, 3), "mode": "all" }]),
    )
    .await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("object_overlap")),
        "{v}"
    );
    assert_eq!(places_of(&f, wb).await, before);
}

// ── cost ────────────────────────────────────────────────────────────────────────────────────

/// 1,000 threads and one insert: the added time of the write, printed for the report.
#[tokio::test]
async fn timing_1000_threads_and_one_insert() {
    let f = fx().await;
    let bare = sheet_workbook(&f).await;
    let full = sheet_workbook(&f).await;
    sqlx::query(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, r, c, created_by) \
         SELECT gen_random_uuid(), $1, 'cell', 's1', g, 1, $2 FROM generate_series(1, 1000) g",
    )
    .bind(full)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let insert = json!([{ "op": "insert_rows", "at": 0, "count": 1 }]);
    let mut times = [Vec::new(), Vec::new()];
    for round in 0..6 {
        for (i, wb) in [bare, full].into_iter().enumerate() {
            let t = Instant::now();
            ops(&f, wb, insert.clone()).await;
            if round > 0 {
                times[i].push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (b, w) = (median(&mut times[0]), median(&mut times[1]));
    println!(
        "B6 timing: insert without threads {b:.1} ms, with 1000 threads {w:.1} ms, added {:.1} ms",
        w - b
    );
    let moved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1 AND r = 7 AND c = 1",
    )
    .bind(full)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(moved, 1, "six inserts moved row 1's thread to row 7");
}
