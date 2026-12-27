//! G7b B2 — the contract of conditional formatting and alternating colours (plan
//! 2026-12-25-r5-sheets-g7b-format-plan.md, "API contract"). Literals are hand-written JSON, never
//! produced from the structs, so a renamed field or tag fails here.

mod g7a_common;

use axum::http::StatusCode;
use egret_sheets::sheet::content::{canonical_bytes, canonicalise, hash, SheetContent};
use egret_sheets::{
    openapi, ApplyOpsRequest, ApplyOpsResponse, Banding, CellOp, CondRule, FormatViewRequest,
    FormatViewResponse, ObjectHeader, SheetObject, SheetSnapshot, WindowResponse,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use g7a_common::{fixture, one_sheet_workbook, send};

/// `v` reads as `T` and is written back the same.
fn round_trips<T: DeserializeOwned + Serialize>(v: Value) -> T {
    let read: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{e}: {v}"));
    assert_eq!(serde_json::to_value(&read).unwrap(), v);
    read
}

fn cells_target() -> Value {
    json!({ "kind": "cells", "ranges": [{ "r0": 0, "c0": 3, "r1": 9, "c1": 3 }] })
}

fn whens() -> Vec<Value> {
    let mut out = Vec::new();
    for op in ["gt", "gte", "lt", "lte", "eq", "ne"] {
        out.push(json!({ "kind": "number", "op": op, "a": "50000" }));
    }
    for op in ["between", "not_between"] {
        out.push(json!({ "kind": "number", "op": op, "a": "1", "b": "10.5" }));
    }
    for op in [
        "contains",
        "not_contains",
        "starts_with",
        "ends_with",
        "equals",
    ] {
        out.push(json!({ "kind": "text", "op": op, "value": "NỘI" }));
    }
    out.push(json!({ "kind": "empty" }));
    out.push(json!({ "kind": "not_empty" }));
    out.push(json!({ "kind": "formula", "formula": "=$A1>B$1" }));
    out
}

fn scales() -> Vec<Value> {
    let end = |kind: &str| json!({ "kind": kind, "color": "#f8696b" });
    let at = |kind: &str| json!({ "kind": kind, "value": "50", "color": "#ffeb84" });
    vec![
        json!({ "kind": "scale", "min": end("min"), "max": end("max") }),
        json!({ "kind": "scale", "min": at("number"), "mid": at("percent"), "max": at("percentile") }),
    ]
}

#[test]
fn every_rule_shape_round_trips() {
    for when in whens() {
        round_trips::<CondRule>(json!({
            "id": "cf_1a2b3c4d", "target": cells_target(), "when": when,
            "style": { "b": true, "i": false, "u": true, "strike": true, "color": "#b42318", "fill": "#fde2e1" },
            "stop": true
        }));
    }
    for when in scales() {
        round_trips::<CondRule>(json!({ "id": "s", "target": cells_target(), "when": when }));
    }
    round_trips::<CondRule>(json!({
        "id": "t", "target": { "kind": "columns", "columns": ["amount"] },
        "when": { "kind": "empty" }, "style": { "fill": "#ffffff" }
    }));
}

#[test]
fn explicit_nulls_and_false_read_like_absent() {
    let short = json!({ "id": "a", "target": cells_target(),
        "when": { "kind": "number", "op": "gt", "a": "1" }, "style": { "b": true } });
    let long: CondRule = serde_json::from_value(json!({
        "id": "a", "target": cells_target(), "stop": false,
        "when": { "kind": "number", "op": "gt", "a": "1", "b": null },
        "style": { "b": true, "i": null, "u": null, "strike": null, "color": null, "fill": null }
    }))
    .unwrap();
    assert_eq!(serde_json::to_value(long).unwrap(), short);
}

#[test]
fn banding_round_trips_with_and_without_a_header() {
    let range = json!({ "r0": 0, "c0": 0, "r1": 9, "c1": 3 });
    round_trips::<Banding>(
        json!({ "id": "b1", "range": range, "first": "#ffffff", "second": "#f3f4f6" }),
    );
    round_trips::<Banding>(json!({ "id": "b1", "range": range, "header": "#111827",
        "first": "#ffffff", "second": "#f3f4f6" }));
}

fn every_op() -> Vec<Value> {
    let rule = json!({ "id": "cf_1", "target": cells_target(), "when": { "kind": "empty" },
        "style": { "fill": "#fde2e1" } });
    let band = json!({ "id": "b1", "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 3 },
        "first": "#ffffff", "second": "#f3f4f6" });
    let column_rule = json!({ "id": "cf_1", "target": { "kind": "columns", "columns": ["amount"] },
        "when": { "kind": "empty" }, "style": { "fill": "#fde2e1" } });
    vec![
        json!({ "op": "cond_insert", "rule": rule, "at": 0 }),
        json!({ "op": "cond_insert", "tab": "s2", "object": "t1", "rule": column_rule, "at": 3 }),
        json!({ "op": "cond_update", "rule": rule }),
        json!({ "op": "cond_delete", "id": "cf_1" }),
        json!({ "op": "cond_delete", "object": "t1", "id": "cf_1" }),
        json!({ "op": "cond_move", "id": "cf_1", "to": 2 }),
        json!({ "op": "band_set", "band": band }),
        json!({ "op": "band_delete", "id": "b1" }),
    ]
}

#[test]
fn every_op_round_trips_and_is_read_by_the_request() {
    for op in every_op() {
        round_trips::<CellOp>(op);
    }
    let req = ApplyOpsRequest::parse(json!({ "ops": every_op() })).expect("the request parses");
    assert_eq!(req.ops.len(), every_op().len());
}

#[test]
fn format_view_round_trips() {
    round_trips::<FormatViewRequest>(
        json!({ "session": "v1.x", "range": { "r0": 0, "c0": 0, "r1": 99, "c1": 25 } }),
    );
    let view: FormatViewResponse = round_trips(json!({
        "rev": 42,
        "styles": [{ "fill": "#fde2e1" }, { "b": true, "color": "#b42318" }],
        "cells": [[0, 3, 0], [4, 3, 1]],
        "skipped": [
            { "rule": "cf_1", "reason": "masked" },
            { "rule": "cf_2", "reason": "too_slow" },
            { "rule": "cf_3", "reason": "formula_error" },
            { "rule": "cf_4", "reason": "source_unavailable" }
        ]
    }));
    assert_eq!(view.cells[1], [4, 3, 1]);
}

#[test]
fn a_window_carries_cond_only_when_its_table_has_rules() {
    let plain = json!({ "offset": 0, "rows": [], "total": 0, "total_exact": true,
        "session": "v1.x", "data_as_of": "2026-12-27T00:00:00Z" });
    round_trips::<WindowResponse>(plain.clone());
    let mut with = plain;
    with["cond"] = json!({ "styles": [{ "b": true }], "cells": [[0, 1, 0]],
        "skipped": [{ "rule": "cf_1", "reason": "masked" }] });
    round_trips::<WindowResponse>(with);
}

#[test]
fn rules_are_additive_where_older_clients_read() {
    let rule = json!({ "id": "cf_1", "target": { "kind": "columns", "columns": ["amount"] },
        "when": { "kind": "empty" }, "style": { "b": true } });
    // A table and its header without rules have no new key.
    let mut table = json!({ "type": "table", "id": "t1", "name": "Orders",
        "anchor": { "r": 0, "c": 0 }, "size": { "rows": 10, "cols": 2 }, "fill_sheet": false,
        "source": { "type": "table", "catalog": "iceberg", "schema": "sales", "table": "orders",
            "database_id": "00000000-0000-0000-0000-000000000001" },
        "columns": [], "order": [], "sort": [], "filters": [], "frozen": { "columns": 0 } });
    let read: SheetObject = serde_json::from_value(table.clone()).expect("a table");
    assert!(serde_json::to_value(&read)
        .unwrap()
        .get("cond_formats")
        .is_none());
    table["cond_formats"] = json!([rule]);
    let read: SheetObject = serde_json::from_value(table).unwrap();
    assert_eq!(
        serde_json::to_value(&read).unwrap()["cond_formats"],
        json!([rule])
    );

    let mut header = json!({ "id": "t1", "type": "table", "name": "Orders",
        "anchor": { "r": 0, "c": 0 }, "footprint": null, "columns": [], "data_as_of": null,
        "pinned": false, "px": null, "fill_sheet": false,
        "viz_type": null, "pivot": null });
    round_trips::<ObjectHeader>(header.clone());
    header["cond_formats"] = json!([rule]);
    round_trips::<ObjectHeader>(header);

    // So has a snapshot.
    let old = json!({ "rows": 1, "cols": 1, "cells": [], "styles": [], "col_widths": {},
        "row_heights": {}, "frozen": { "rows": 0, "columns": 0 }, "truncated": false, "merges": [] });
    round_trips::<SheetSnapshot>(old);

    // The answer to an edit names both lists only when they changed.
    let plain = json!({ "rev": 1, "version": 1, "changed": [], "styles": [], "inverse": [],
        "rows": 1, "cols": 1, "reload": false });
    round_trips::<ApplyOpsResponse>(plain.clone());
    let mut with = plain;
    with["cond_formats"] = json!([{ "tab": "s1", "rules": [rule] }]);
    with["banding"] = json!([{ "tab": "s1", "bands": [] }]);
    round_trips::<ApplyOpsResponse>(with);
}

/// Content as S3 wrote it, before any G7 field.
const S3_CONTENT: &str = r##"{"cells":[[0,0,"Region",1314100592],[1,1,"12",1075180063],[2,1,"=SUM(B2)",1075180063]],"col_widths":{"0":140},"cols":26,"frozen":{"columns":0,"rows":1},"row_heights":{"3":32},"rows":1000,"styles":[{"id":0},{"h":"right","id":1075180063,"num_fmt":"#,##0.00"},{"b":true,"id":1314100592}]}"##;

#[test]
fn old_content_hash_is_unchanged() {
    let before: SheetContent = serde_json::from_str(S3_CONTENT).unwrap();
    let again = canonicalise(&before).unwrap();
    assert_eq!(
        String::from_utf8(canonical_bytes(&again)).unwrap(),
        S3_CONTENT
    );
    assert_eq!(hash(&again), hash(&before));
    // The empty sheet's reference is the one stored for every new tab since S2.
    assert_eq!(
        String::from_utf8(canonical_bytes(&SheetContent::default())).unwrap(),
        r#"{"cells":[],"col_widths":{},"cols":26,"frozen":{"columns":0,"rows":0},"row_heights":{},"rows":1000,"styles":[{"id":0}]}"#
    );
}

#[test]
fn stored_rules_and_bands_sit_in_alphabetical_order_and_round_trip() {
    let rule = r##"{"id":"cf_1","target":{"kind":"cells","ranges":[{"r0":0,"c0":0,"r1":1,"c1":1}]},"when":{"kind":"empty"},"style":{"b":true}}"##;
    let band = r##"{"id":"b1","range":{"r0":0,"c0":0,"r1":1,"c1":1},"first":"#ffffff","second":"#eeeeee"}"##;
    let text = format!(
        r#"{{"banding":[{band}],"cells":[],"col_widths":{{}},"cols":26,"cond_formats":[{rule}],"frozen":{{"columns":0,"rows":0}},"row_heights":{{}},"rows":1000,"styles":[{{"id":0}}]}}"#
    );
    let read: SheetContent = serde_json::from_str(&text).unwrap();
    let again = canonicalise(&read).unwrap();
    assert_eq!(String::from_utf8(canonical_bytes(&again)).unwrap(), text);
}

#[test]
fn the_document_tags_rules_and_names_the_route() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let schemas = &doc["components"]["schemas"];
    for (name, tag) in [
        ("CondWhen", "kind"),
        ("CondTarget", "kind"),
        ("CellOp", "op"),
    ] {
        assert_eq!(
            schemas[name]["discriminator"]["propertyName"], tag,
            "{name}"
        );
    }
    for name in [
        "CondRule",
        "CondStyle",
        "Banding",
        "WindowCond",
        "CondSkip",
        "CondNumOp",
    ] {
        assert!(schemas[name].is_object(), "{name}");
    }
    let route = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells/format-view";
    assert!(doc["paths"][route]["post"].is_object());
}

/// A reader gets an answer; a stranger learns nothing.
#[tokio::test]
async fn format_view_is_behind_the_read_check() {
    let f = fixture().await;
    let (id, _) = one_sheet_workbook(&f).await;
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/s1/cells/format-view", f.slug);
    let body = json!({ "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 9 } });
    let owner = Some(f.owner_tok.as_str());
    let (s, _, v) = send(&f.app, "POST", &uri, owner, &[], Some(body.clone())).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let none = json!([]);
    assert_eq!(
        (&v["cells"], &v["styles"], &v["skipped"]),
        (&none, &none, &none)
    );
    let missing = uri.replace(&id.to_string(), "00000000-0000-0000-0000-0000000000ff");
    let (s, _, _) = send(&f.app, "POST", &missing, owner, &[], Some(body.clone())).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = send(&f.app, "POST", &uri, None, &[], Some(body)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}
