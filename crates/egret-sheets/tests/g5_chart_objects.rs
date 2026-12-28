//! G5 T1 — the stacking order and a chart on a sheet of its own, through the routes (plan
//! 2026-12-25-r5-sheets-g5-floating-charts-plan.md). DB-gated on `egret_test`.

mod g3_common;

use axum::http::StatusCode;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn chart(id: &str, name: &str) -> Value {
    json!({
        "type": "chart", "id": id, "name": name, "anchor": { "r": 5, "c": 5 },
        "px": { "w": 480, "h": 300 },
        "viz": { "source": { "range": { "tab": "s1", "headers": true,
                                        "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 } } },
                 "viz_type": "bar",
                 "params": { "version": 2, "settings": {}, "spec": {
                     "metrics": [], "dimensions": [], "columns": [], "filters": [], "orderby": [],
                     "row_limit": 1000, "rollup_groups": [], "temporal_units": {} } },
                 "filters": [] }
    })
}

fn own(id: &str, name: &str) -> Value {
    let mut c = chart(id, name);
    c["fill_sheet"] = json!(true);
    c["home"] = json!({ "tab": "s1", "anchor": { "r": 5, "c": 5 } });
    c
}

struct Book {
    f: Fixture,
    id: Uuid,
}

impl Book {
    /// Sheets `s1` and `s2`; `s1` holds typed cells and the chart `c1`.
    async fn new() -> Self {
        let f = fixture(2).await;
        let mut doc = schema_2_sheet_doc();
        doc["tabs"][0]["objects"] = json!([chart("c1", "Revenue")]);
        let mut second = doc["tabs"][0].clone();
        second["key"] = json!("s2");
        second["name"] = json!("Sheet 2");
        second["objects"] = json!([]);
        doc["tabs"].as_array_mut().unwrap().push(second);
        let (s, v) = create_workbook(&f, &f.owner_tok, "Book", doc).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let b = Self {
            id: Uuid::parse_str(v["id"].as_str().unwrap()).unwrap(),
            f,
        };
        b.ops_ok("s1", json!([set(0, 0, "month"), set(0, 1, "sum")]))
            .await;
        b
    }

    async fn rev(&self) -> i64 {
        current_rev(&self.f, self.id).await
    }

    async fn doc(&self) -> Value {
        get_workbook(&self.f, self.id).await["doc"].clone()
    }

    async fn put(&self, doc: Value) -> (StatusCode, Value) {
        let rev = self.rev().await.to_string();
        let (s, _, v) =
            put_workbook(&self.f, &self.f.owner_tok, self.id, Some(&rev), None, doc).await;
        (s, v)
    }

    async fn ops(&self, tab: &str, ops: Value) -> (StatusCode, Value) {
        let rev = self.rev().await;
        post_ops_on(&self.f, &self.f.owner_tok, self.id, tab, rev, ops).await
    }

    async fn ops_ok(&self, tab: &str, ops: Value) {
        let (s, v) = self.ops(tab, ops).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    /// Moves `c1` to the sheet `s2` as its own, with one save.
    async fn move_out(&self) {
        let (s, v) = self
            .put(with_objects(
                self.doc().await,
                vec![],
                vec![own("c1", "Revenue")],
            ))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    /// `ops` answer `status`, and neither the revision nor the document moves.
    async fn refused(&self, tab: &str, ops: Value, status: StatusCode) -> Value {
        let (rev, doc) = (self.rev().await, self.doc().await);
        let (s, v) = self.ops(tab, ops.clone()).await;
        assert_eq!(s, status, "{ops}: {v}");
        assert_eq!((self.rev().await, self.doc().await), (rev, doc), "{ops}");
        v
    }
}

fn set(r: u32, c: u32, v: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": v })
}

fn with_objects(mut doc: Value, s1: Vec<Value>, s2: Vec<Value>) -> Value {
    for (i, list) in [s1, s2].into_iter().enumerate() {
        let tab = doc["tabs"][i].as_object_mut().unwrap();
        tab.remove("objects");
        if !list.is_empty() {
            tab.insert("objects".into(), json!(list));
        }
    }
    doc
}

#[tokio::test]
async fn one_save_moves_a_chart_to_its_own_sheet_and_one_moves_it_back() {
    let b = Book::new().await;
    let (rev, start) = (b.rev().await, b.doc().await);
    b.move_out().await;
    assert_eq!(b.rev().await, rev + 1);
    let there = b.doc().await;
    assert!(there["tabs"][0].get("objects").is_none(), "{there}");
    assert_eq!(there["tabs"][1]["objects"], json!([own("c1", "Revenue")]));
    // A save that changes nothing about it is not checked as a new one.
    let mut renamed = there.clone();
    renamed["tabs"][0]["name"] = json!("Home");
    let (s, v) = b.put(renamed).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = b.put(start.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(b.rev().await, rev + 3);
    assert_eq!(b.doc().await, start);
}

#[tokio::test]
async fn a_chart_does_not_fill_a_sheet_that_holds_something() {
    let b = Book::new().await;
    b.ops_ok("s2", json!([set(900, 30, "typed")])).await;
    let doc = b.doc().await;
    let needs_empty = "A chart that fills its sheet needs an empty sheet";
    let alone = "A chart that fills its sheet must be alone on it";
    for (s1, s2, sentence) in [
        (vec![], vec![own("c1", "Revenue")], needs_empty),
        (
            vec![],
            vec![own("c1", "Revenue"), chart("c2", "Other")],
            alone,
        ),
        (
            vec![],
            vec![own("c1", "Revenue"), own("c2", "Other")],
            alone,
        ),
        // Filling the sheet it stands on is no different.
        (vec![own("c1", "Revenue")], vec![], needs_empty),
    ] {
        let rev = b.rev().await;
        let (s, v) = b.put(with_objects(doc.clone(), s1, s2)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v.to_string().contains(sentence), "{sentence}: {v}");
        assert!(v.to_string().contains("fill_sheet"), "the field: {v}");
        assert_eq!(b.rev().await, rev);
    }
    // A floating chart may stand on the same sheet.
    let (s, v) = b
        .put(with_objects(doc, vec![], vec![chart("c1", "Revenue")]))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn nothing_can_be_put_on_a_charts_own_sheet() {
    let b = Book::new().await;
    b.move_out().await;
    let table = json!({ "type": "table", "id": "o1", "name": "Orders", "anchor": { "r": 0, "c": 0 },
        "size": { "rows": 5, "cols": 2 },
        "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                    "sql": "SELECT 1" } });
    for op in [
        set(1000, 100, "typed"),
        json!({ "op": "set_range", "r": 0, "c": 0, "inputs": [["a", "b"]] }),
        json!({ "op": "insert_rows", "at": 0, "count": 1 }),
        json!({ "op": "insert_cols", "at": 3, "count": 1 }),
        json!({ "op": "object_insert", "object": chart("c2", "Other") }),
        json!({ "op": "object_insert", "object": table }),
    ] {
        let v = b.refused("s2", json!([op]), StatusCode::CONFLICT).await;
        let text = v.to_string();
        assert!(text.contains("object_overlap"), "{op}: {v}");
        assert!(text.contains("Revenue"), "names the chart, {op}: {v}");
    }
    // The same from another sheet: a chart that floats there cannot land on this one.
    b.ops_ok(
        "s1",
        json!([{ "op": "object_insert", "object": chart("c2", "Other") }]),
    )
    .await;
    let v = b
        .refused(
            "s1",
            json!([set(9, 9, "x"), { "op": "object_move", "id": "c2",
                    "anchor": { "r": 0, "c": 0 }, "to_tab": "s2" }]),
            StatusCode::CONFLICT,
        )
        .await;
    assert_eq!(v["details"]["index"], 1, "{v}");
    assert_eq!(v["details"]["object"], "Revenue", "{v}");
    // Elsewhere it moves as before.
    b.ops_ok(
        "s1",
        json!([{ "op": "object_move", "id": "c2", "anchor": { "r": 0, "c": 0 } }]),
    )
    .await;
}

fn ids(doc: &Value, tab: usize) -> Vec<String> {
    let list = doc["tabs"][tab]["objects"].as_array();
    list.into_iter()
        .flatten()
        .map(|o| o["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_order_of_charts_is_stored_and_undone() {
    let b = Book::new().await;
    let insert = |id: &str| json!({ "op": "object_insert", "object": chart(id, id) });
    b.ops_ok("s1", json!([insert("c2"), insert("c3")])).await;
    let start = b.doc().await;
    let order = |index: u32| json!([{ "op": "object_order", "id": "c1", "index": index }]);
    drain_audit(&b.f).await;
    let (s, v) = b.ops("s1", order(9)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&b.doc().await, 0), ["c2", "c3", "c1"]);
    // The answer has the whole list, and the audit counts the change without naming anything.
    assert_eq!(v["objects"][0]["tab"], "s1", "{v}");
    assert_eq!(v["objects"][0]["objects"][2]["id"], "c1", "{v}");
    let seen = drain_audit(&b.f).await;
    let detail = sheet_mutation(&seen, "sheet.update", b.id).expect("an audit event");
    assert_eq!(detail["objects_changed"], 1, "{detail}");
    let (s, v) = b.ops("s1", v["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(b.doc().await, start);
    // The same with a move to another sheet, whose undo puts it back between the others.
    let away = json!([{ "op": "object_move", "id": "c2", "anchor": { "r": 0, "c": 0 },
                        "to_tab": "s2", "index": 0 }]);
    let (s, v) = b.ops("s1", away).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&b.doc().await, 0), ["c1", "c3"]);
    let (s, v) = b.ops("s1", v["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(b.doc().await, start);
    let unknown = json!([{ "op": "object_order", "id": "zz", "index": 0 }]);
    let v = b.refused("s1", unknown, StatusCode::BAD_REQUEST).await;
    assert_eq!(v["code"], "invalid_op", "{v}");
}

#[tokio::test]
async fn the_place_it_has_saves_nothing() {
    let b = Book::new().await;
    drain_audit(&b.f).await;
    let same = json!([{ "op": "object_order", "id": "c1", "index": 7 }]);
    let (rev, versions) = (b.rev().await, version_rows(&b.f, b.id).await);
    // Another author: any save would be a version of its own.
    let (s, v) = post_ops_on(&b.f, &b.f.editor_tok, b.id, "s1", rev, same.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rev"], rev, "{v}");
    assert_eq!(v["inverse"], json!([]), "{v}");
    assert_eq!(b.rev().await, rev);
    assert_eq!(version_rows(&b.f, b.id).await, versions);
    assert!(sheet_mutation(&drain_audit(&b.f).await, "sheet.update", b.id).is_none());
    // A stale write is still told, and a request that also does something is saved.
    let (s, v) = post_ops_on(&b.f, &b.f.owner_tok, b.id, "s1", rev - 1, same.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    b.ops_ok("s1", json!([same[0], set(8, 8, "x")])).await;
    assert_eq!(b.rev().await, rev + 1);
}

/// It saves nothing, and still needs the edit lease like every other write.
#[tokio::test]
async fn the_place_it_has_is_refused_while_someone_else_is_editing() {
    use egret_core::ids::{UserId, WorkspaceId};
    use egret_sheets::collab::lease::{self, StartOutcome};
    let b = Book::new().await;
    let same = json!([{ "op": "object_order", "id": "c1", "index": 0 }]);
    let (ws, editor) = (WorkspaceId(b.f.ws), UserId(b.f.editor));
    let started = lease::start(&b.f.db, ws, b.id, editor, Uuid::new_v4()).await;
    assert!(matches!(started, Ok(StartOutcome::Granted { .. })));
    let v = b.refused("s1", same, StatusCode::CONFLICT).await;
    assert_eq!(v["code"], "edit_locked", "{v}");
}

#[tokio::test]
async fn an_update_answers_with_the_stored_size() {
    let b = Book::new().await;
    let mut sent = chart("c1", "Renamed");
    sent["px"] = json!({ "w": 9, "h": 9 });
    let (s, v) = b
        .ops("s1", json!([{ "op": "object_update", "object": sent }]))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["objects"][0]["objects"], json!([chart("c1", "Renamed")]));
    assert_eq!(
        b.doc().await["tabs"][0]["objects"],
        json!([chart("c1", "Renamed")])
    );
}

#[tokio::test]
async fn a_filling_chart_is_deleted_and_comes_back() {
    let b = Book::new().await;
    b.move_out().await;
    let start = b.doc().await;
    let (s, v) = b
        .ops("s2", json!([{ "op": "object_delete", "id": "c1" }]))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(ids(&b.doc().await, 1).is_empty());
    // Undo needs the sheet empty again.
    b.ops_ok("s2", json!([set(3, 3, "typed")])).await;
    b.refused("s2", v["inverse"].clone(), StatusCode::CONFLICT)
        .await;
    b.ops_ok("s2", json!([set(3, 3, "")])).await;
    b.ops_ok("s2", v["inverse"].clone()).await;
    let (now, then) = (b.doc().await, start);
    assert_eq!(now["tabs"][1]["objects"], then["tabs"][1]["objects"]);
}

#[tokio::test]
async fn deleting_a_filling_charts_sheet_or_its_home_is_one_save() {
    let b = Book::new().await;
    b.move_out().await;
    let start = b.doc().await;
    // Its home goes: the chart keeps its sheet and the name of the home.
    let mut homeless = start.clone();
    homeless["tabs"].as_array_mut().unwrap().remove(0);
    homeless["active_tab"] = json!("s2");
    let mut there = homeless["tabs"][0]["objects"][0].clone();
    there["viz"]["source"]["range"]["tab"] = json!("s2");
    homeless["tabs"][0]["objects"][0] = there;
    let (s, v) = b.put(homeless).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let now = b.doc().await;
    assert_eq!(now["tabs"][0]["objects"][0]["home"]["tab"], "s1", "{now}");
    b.ops_ok("s2", json!([{ "op": "object_delete", "id": "c1" }]))
        .await;
    // Its own sheet goes, and the chart with it.
    let b = Book::new().await;
    b.move_out().await;
    let mut gone = b.doc().await;
    gone["tabs"].as_array_mut().unwrap().remove(1);
    let (s, v) = b.put(gone.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(b.doc().await, gone);
}

#[tokio::test]
async fn a_copied_sheet_gives_its_chart_a_new_id() {
    let b = Book::new().await;
    let copy = |id: &str, doc: &Value| {
        let mut doc = doc.clone();
        let mut tab = doc["tabs"][0].clone();
        tab["key"] = json!("s3");
        tab["name"] = json!("Copy");
        tab["objects"][0]["id"] = json!(id);
        doc["tabs"].as_array_mut().unwrap().push(tab);
        doc
    };
    let start = b.doc().await;
    let (s, v) = b.put(copy("c1", &start)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("duplicate id"), "{v}");
    let (s, v) = b.put(copy("c9", &start)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let now = b.doc().await;
    assert_eq!(
        (ids(&now, 0), ids(&now, 2)),
        (vec!["c1".into()], vec!["c9".into()])
    );
}

#[tokio::test]
async fn a_server_at_schema_1_answers_doc_schema() {
    let f = fixture(1).await;
    let (id, rev) = make(&f).await;
    let mut doc = schema_2_sheet_doc();
    doc["tabs"][0]["objects"] = json!([own("c1", "Revenue")]);
    let (s, _, v) = put_workbook(&f, &f.owner_tok, id, Some(&rev.to_string()), None, doc).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v.to_string().contains("doc_schema"), "{v}");
    let order = json!([{ "op": "object_order", "id": "c1", "index": 0 }]);
    let (s, v) = post_ops(&f, &f.owner_tok, id, rev, order).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v.to_string().contains("doc_schema"), "{v}");
}

#[tokio::test]
async fn open_sends_a_charts_size_type_and_whether_it_fills_its_sheet() {
    let b = Book::new().await;
    let header = async |tab: &str| {
        let (s, _, v) = send(
            &b.f.app,
            "POST",
            &format!("/v1/ws/{}/sheets/{}/tabs/{tab}/open", b.f.slug, b.id),
            Some(&b.f.owner_tok),
            &[],
            Some(json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["objects"][0].clone()
    };
    for (tab, fills) in [("s1", false), ("s2", true)] {
        let h = header(tab).await;
        assert_eq!(h["id"], "c1", "{h}");
        assert_eq!(h["px"], json!({ "w": 480, "h": 300 }), "{h}");
        assert_eq!(h["viz_type"], "bar", "{h}");
        assert_eq!(h["fill_sheet"], fills, "{h}");
        assert_eq!(h["footprint"], Value::Null, "{h}");
        assert_eq!(h["anchor"], json!({ "r": 5, "c": 5 }), "{h}");
        if !fills {
            b.move_out().await;
        }
    }
}

/// "Move back" after edits of the home sheet: the stored `home` moved with them, also in the copy of
/// the workbook, and each has its own from then on.
#[tokio::test]
async fn a_home_follows_the_lines_of_its_sheet_here_and_in_a_copy() {
    let b = Book::new().await;
    b.move_out().await;
    let home = |doc: &Value| {
        let at = &doc["tabs"][1]["objects"][0]["home"]["anchor"];
        (at["r"].as_u64().unwrap(), at["c"].as_u64().unwrap())
    };
    let start = b.doc().await;
    let ops = json!([
        { "op": "insert_rows", "at": 2, "count": 3 },
        { "op": "delete_cols", "at": 4, "count": 3 },
    ]);
    let (s, v) = b.ops("s1", ops).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let moved = b.doc().await;
    assert_eq!(home(&moved), (8, 4));
    // The answer holds the chart's own sheet, though the edit was on another.
    assert_eq!(v["objects"][0]["tab"], "s2", "{v}");
    assert_eq!(v["objects"][0]["objects"], moved["tabs"][1]["objects"]);

    let path = format!("/v1/ws/{}/sheets/{}/duplicate", b.f.slug, b.id);
    let body = json!({ "name": "Copy" });
    let tok = Some(b.f.owner_tok.as_str());
    let (s, _, copy) = send(&b.f.app, "POST", &path, tok, &[], Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{copy}");
    let copy = Uuid::parse_str(copy["id"].as_str().unwrap()).unwrap();
    let copied = get_workbook(&b.f, copy).await["doc"].clone();
    assert_eq!(home(&copied), (8, 4));
    let rev = current_rev(&b.f, copy).await;
    let one = json!([{ "op": "insert_rows", "at": 0, "count": 1 }]);
    let (s, w) = post_ops_on(&b.f, &b.f.owner_tok, copy, "s1", rev, one).await;
    assert_eq!(s, StatusCode::OK, "{w}");
    assert_eq!(home(&get_workbook(&b.f, copy).await["doc"]), (9, 4));
    assert_eq!(b.doc().await, moved, "the original stays");
    let rev = current_rev(&b.f, copy).await;
    let undo = w["inverse"].clone();
    let (s, w) = post_ops_on(&b.f, &b.f.owner_tok, copy, "s1", rev, undo).await;
    assert_eq!(s, StatusCode::OK, "{w}");
    assert_eq!(home(&get_workbook(&b.f, copy).await["doc"]), (8, 4));

    let (s, v) = b.ops("s1", v["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(home(&b.doc().await), (5, 5), "undo");
    assert_eq!(b.doc().await["tabs"][1], start["tabs"][1]);
    let (s, v) = b.ops("s1", v["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(home(&b.doc().await), (8, 4), "redo");
}

/// The home sheet is deleted: edits of the other sheets go on and leave the name of the home.
#[tokio::test]
async fn a_home_on_a_deleted_sheet_stays_as_it_is() {
    let b = Book::new().await;
    b.move_out().await;
    let mut doc = b.doc().await;
    let mut third = doc["tabs"][0].clone();
    third["key"] = json!("s3");
    third["name"] = json!("Sheet 3");
    third["objects"] = json!([]);
    let tabs = doc["tabs"].as_array_mut().unwrap();
    tabs.push(third);
    tabs.remove(0);
    tabs[0]["objects"][0]["viz"]["source"]["range"]["tab"] = json!("s3");
    doc["active_tab"] = json!("s2");
    let (s, v) = b.put(doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let before = b.doc().await["tabs"][0]["objects"].clone();
    assert_eq!(before[0]["home"]["tab"], "s1");
    let ops = json!([{ "op": "delete_rows", "at": 4, "count": 3 },
                     { "op": "insert_cols", "at": 0, "count": 2 }]);
    let (s, v) = b.ops("s3", ops).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The cells the chart reads are on this sheet: they follow, its home does not.
    let mut after = before.clone();
    after[0]["viz"]["source"]["range"]["range"] = json!({ "r0": 0, "c0": 2, "r1": 2, "c1": 3 });
    assert_eq!(b.doc().await["tabs"][0]["objects"], after);
    b.ops_ok("s3", v["inverse"].clone()).await;
    assert_eq!(b.doc().await["tabs"][0]["objects"], before);
}
