//! G6 T4: the contract for Extract, Update extract and Explode (plan
//! 2026-12-25-r5-sheets-g6-extract-functions-plan.md, "API contract"). Every literal is
//! hand-written JSON, never produced from the structs.

mod common;
mod s5_common;

use axum::http::StatusCode;
use egret_sheets::sheet::content::{canonical_bytes, canonicalise, hash, Grid, SheetContent};
use egret_sheets::{
    ApplyOpsRequest, ApplyOpsResponse, CellOp, ExtractPreview, ExtractPreviewRequest, SheetSnapshot,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

/// A tab with a merge as G7a stores it, and the sha256 of these bytes.
const G7A_CONTENT: &str = r##"{"cells":[[0,0,"Region",1314100592],[1,1,"12",0]],"col_widths":{"0":140},"cols":26,"frozen":{"columns":0,"rows":1},"merges":[[0,0,0,1]],"row_heights":{},"rows":1000,"styles":[{"id":0},{"b":true,"id":1314100592}]}"##;
const G7A_HASH: &str = "5a9b168e66d030c666e396f65725a1e43d1ad376601edac220e31e6f5e50988e";

fn round_trip<T: Serialize + DeserializeOwned>(literal: Value) -> T {
    let parsed: T = serde_json::from_value(literal.clone()).expect("parses");
    assert_eq!(serde_json::to_value(&parsed).unwrap(), literal);
    parsed
}

fn extract_op() -> Value {
    json!({ "op": "extract", "object": "o1", "source_session": "v1.a.b", "review": "r1",
            "at": { "r": 0, "c": 5 }, "header": true, "link": false,
            "skip_columns": ["salary"], "accept_unknown": ["note"] })
}

fn all_ops() -> Vec<Value> {
    vec![
        extract_op(),
        json!({ "op": "extract_update", "id": "x1", "source_session": null, "review": "r1",
                "skip_columns": [], "accept_unknown": [] }),
        json!({ "op": "extract_unlink", "id": "x1" }),
        json!({ "op": "extract_unlink", "tab": "s2", "id": "x1" }),
        json!({ "op": "extract_relink", "tab": "s2", "seal": "s" }),
        json!({ "op": "explode", "object": "o1", "source_session": "v1.a.b", "review": "r1",
                "header": false, "skip_columns": [], "accept_unknown": [] }),
    ]
}

/// A link as an answer has it.
fn shown() -> Value {
    let mut l = link();
    l.as_object_mut().unwrap().remove("columns");
    l
}

fn link() -> Value {
    json!({ "id": "x1", "object": "o1", "range": { "r0": 0, "c0": 5, "r1": 3, "c1": 6 },
            "header": true, "columns": ["id", "amount"], "at": "2026-12-26T01:02:03Z" })
}

fn parse(op: Value) -> Result<ApplyOpsRequest, (String, String)> {
    ApplyOpsRequest::parse(json!({ "ops": [op] })).map_err(|e| (e.field, e.message))
}

#[test]
fn every_shape_round_trips() {
    for op in all_ops() {
        round_trip::<CellOp>(op);
    }
    round_trip::<ExtractPreviewRequest>(json!({
        "object": "o1", "source_session": "v1.a.b", "mode": "extract",
        "at": { "r": 0, "c": 5 }, "header": true, "extract_id": null
    }));
    for mode in ["explode", "update"] {
        round_trip::<ExtractPreviewRequest>(json!({
            "object": "o1", "source_session": null, "mode": mode, "at": null,
            "header": true, "extract_id": "x1"
        }));
    }
    for blocked in [
        json!({ "kind": "cells", "range": { "r0": 1, "c0": 5, "r1": 1, "c1": 5 }, "name": null }),
        json!({ "kind": "merge", "range": { "r0": 1, "c0": 5, "r1": 1, "c1": 6 }, "name": null }),
        json!({ "kind": "object", "range": { "r0": 1, "c0": 5, "r1": 9, "c1": 6 }, "name": "Orders" }),
        json!({ "kind": "sheet_edge", "range": { "r0": 1, "c0": 5, "r1": 9, "c1": 6 }, "name": null }),
        Value::Null,
    ] {
        round_trip::<ExtractPreview>(json!({
            "review": "r1", "rows": 1200, "columns": 6, "cells": 7206, "max_cells": 100000,
            "range": { "r0": 0, "c0": 5, "r1": 1200, "c1": 10 },
            "masked": ["salary"], "unknown": [], "blank": ["salary"], "blocked_by": blocked,
            "used_by": ["Sheet2!B4", "Chart 1"]
        }));
    }
    let v = round_trip::<ExtractPreview>(json!({
        "review": "r1", "rows": 0, "columns": 0, "cells": 0, "max_cells": 100000, "range": null,
        "masked": [], "unknown": [], "blank": [], "blocked_by": null, "used_by": []
    }));
    assert!(v.range.is_none());
}

fn response() -> Value {
    json!({ "rev": 3, "version": 2, "changed": [], "styles": [], "inverse": [], "rows": 1000,
            "cols": 26, "reload": false })
}

#[test]
fn the_new_response_fields_are_absent_when_empty_and_round_trip_when_not() {
    let plain: ApplyOpsResponse = round_trip(response());
    assert!(plain.extract.is_none() && plain.extracts.is_empty());
    let mut full = response();
    full["extract"] = json!({ "rows": 3, "columns": 2, "skipped": ["salary"], "long_numbers": 1,
                              "truncated": 0 });
    full["extracts"] = json!([shown()]);
    round_trip::<ApplyOpsResponse>(full);

    let snap = json!({ "rows": 1000, "cols": 26, "cells": [], "styles": [], "col_widths": {},
                       "row_heights": {}, "frozen": { "rows": 0, "columns": 0 },
                       "truncated": false, "merges": [] });
    assert!(round_trip::<SheetSnapshot>(snap.clone())
        .extracts
        .is_empty());
    let mut linked = snap;
    linked["extracts"] = json!([shown()]);
    round_trip::<SheetSnapshot>(linked);
}

#[test]
fn extract_tags_are_accepted() {
    for op in all_ops() {
        assert!(parse(op.clone()).is_ok(), "{op}: {:?}", parse(op.clone()));
    }
}

#[test]
fn unknown_and_missing_fields_are_refused() {
    for op in all_ops() {
        let mut extra = op.clone();
        extra["run_as"] = json!("owner");
        let (field, message) = parse(extra).unwrap_err();
        assert_eq!(field, "ops[0].run_as", "{op}: {message}");
        // An extract writes to the sheet in the path; only an undo names another one.
        let mut tab = op.clone();
        tab["tab"] = json!("s2");
        let undo = ["extract_unlink", "extract_relink"].contains(&op["op"].as_str().unwrap());
        assert_eq!(
            parse(tab).map_err(|e| e.0).err(),
            (!undo).then(|| "ops[0].tab".into())
        );
    }
    // What the person reviewed is never optional.
    for key in ["review", "skip_columns", "accept_unknown", "source_session"] {
        let mut op = extract_op();
        op.as_object_mut().unwrap().remove(key);
        assert!(parse(op).is_err(), "{key} may not be left out");
    }
    let mut req = json!({ "object": "o1", "source_session": null, "mode": "extract", "at": null,
                          "header": true, "extract_id": null });
    req["as_user"] = json!("x");
    assert!(serde_json::from_value::<ExtractPreviewRequest>(req).is_err());
}

#[test]
fn column_lists_hold_at_most_500() {
    for key in ["skip_columns", "accept_unknown"] {
        let ids = |n: usize| (0..n).map(|i| format!("c{i}")).collect::<Vec<_>>();
        let mut op = extract_op();
        op[key] = json!(ids(500));
        assert!(parse(op.clone()).is_ok());
        op[key] = json!(ids(501));
        assert_eq!(parse(op).unwrap_err().0, format!("ops[0].{key}"));
    }
}

#[test]
fn old_content_hash_is_unchanged() {
    let old: SheetContent = serde_json::from_str(G7A_CONTENT).unwrap();
    let again = canonicalise(&old).unwrap();
    assert_eq!(
        String::from_utf8(canonical_bytes(&again)).unwrap(),
        G7A_CONTENT
    );
    assert_eq!(hex::encode(hash(&again)), G7A_HASH);
}

#[test]
fn links_are_stored_in_alphabetical_place_and_survive_the_grid() {
    let mut v: Value = serde_json::from_str(G7A_CONTENT).unwrap();
    v["extracts"] = json!([{ "at": "2026-12-26T01:02:03Z", "columns": ["id", "amount"],
                             "header": true, "id": "x1", "object": "o1", "range": [0, 5, 3, 6] }]);
    let c: SheetContent = serde_json::from_value(v).unwrap();
    let grid = Grid::from_content(&c).unwrap();
    assert_eq!(
        serde_json::to_value(&grid.extracts).unwrap(),
        json!([link()])
    );
    let text = String::from_utf8(canonical_bytes(&grid.to_content())).unwrap();
    assert!(
        text.contains(r#""cols":26,"extracts":[{"at":"2026-12-26T01:02:03Z","columns":["id","amount"],"header":true,"id":"x1","object":"o1","range":[0,5,3,6]}],"frozen""#),
        "{text}"
    );
    assert_ne!(hex::encode(hash(&grid.to_content())), G7A_HASH);
}

#[tokio::test]
async fn extract_with_another_op_is_extract_not_alone() {
    let f = common::fixture_with(|st| st.sheets.doc_schema = 2).await;
    let wb = s5_common::sheet_workbook(&f).await;
    let set = json!({ "op": "set", "r": 0, "c": 0, "input": "x" });
    // An undo has the links beside other ops; what reads a table stands alone.
    let alone =
        |op: &Value| !["extract_unlink", "extract_relink"].contains(&op["op"].as_str().unwrap());
    for op in all_ops().into_iter().filter(alone) {
        for ops in [json!([op, set]), json!([set, op]), json!([op, op])] {
            let (_, etag) = s5_common::get_wb(&f, wb, &f.owner_tok).await;
            let (s, _, v) = f
                .call_with(
                    "POST",
                    &format!("/{wb}/tabs/s1/cells"),
                    &f.owner_tok,
                    &[("if-match", etag.as_str())],
                    Some(json!({ "ops": ops })),
                )
                .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
            assert_eq!(v["code"], "extract_not_alone");
            assert_eq!(
                v["error"],
                "Extract must be the only change in the request."
            );
            let (_, after) = s5_common::get_wb(&f, wb, &f.owner_tok).await;
            assert_eq!(after, etag, "nothing was saved");
        }
    }
}
