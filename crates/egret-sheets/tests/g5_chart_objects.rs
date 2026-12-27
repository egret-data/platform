//! G5 T1 — a chart on a sheet of its own, and what the frozen ops answer until they are built
//! (plan 2026-12-25-r5-sheets-g5-floating-charts-plan.md). DB-gated on `egret_test`.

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

#[tokio::test]
async fn what_is_frozen_but_not_built_answers_501_and_stores_nothing() {
    let b = Book::new().await;
    let at = json!({ "r": 1, "c": 1 });
    let mut homed = chart("c2", "Other");
    homed["home"] = json!({ "tab": "s1", "anchor": at });
    for op in [
        json!({ "op": "object_order", "id": "c1", "index": 0 }),
        json!({ "op": "object_move", "id": "c1", "anchor": at, "index": 0 }),
        json!({ "op": "object_move", "id": "c1", "anchor": at, "to_tab": "s2", "index": 9 }),
        json!({ "op": "object_insert", "tab": "s2", "object": own("c2", "Other") }),
        json!({ "op": "object_insert", "tab": "s2", "object": homed }),
        json!({ "op": "object_update", "object": own("c1", "Revenue") }),
    ] {
        let list = json!([set(7, 7, "x"), op]);
        let v = b.refused("s1", list, StatusCode::NOT_IMPLEMENTED).await;
        assert!(v.to_string().contains("not_implemented"), "{op}: {v}");
    }
    b.move_out().await;
    for op in [
        json!({ "op": "object_move", "id": "c1", "anchor": at, "to_tab": "s1" }),
        json!({ "op": "object_resize", "id": "c1", "px": { "w": 200, "h": 200 } }),
        json!({ "op": "object_update", "object": chart("c1", "Revenue") }),
        json!({ "op": "object_delete", "id": "c1" }),
    ] {
        b.refused("s2", json!([op]), StatusCode::NOT_IMPLEMENTED)
            .await;
    }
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
