//! G5 T1 — the frozen wire shapes of floating charts (plan
//! 2026-12-25-r5-sheets-g5-floating-charts-plan.md, "Frozen API contract"). Every literal is
//! hand-written JSON, so a renamed field or tag fails here.

use egret_sheets::doc::validate;
use egret_sheets::{
    check_object_json, ApplyOpsRequest, ChartHome, ObjectHeader, SheetObject, WorkbookDoc,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

fn round_trip<T: DeserializeOwned + Serialize>(literal: Value) {
    let parsed: T =
        serde_json::from_value(literal.clone()).unwrap_or_else(|e| panic!("{e}: {literal}"));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), literal);
}

fn chart(id: &str) -> Value {
    json!({
        "type": "chart", "id": id, "name": "Revenue", "anchor": { "r": 2, "c": 6 },
        "px": { "w": 480, "h": 300 },
        "viz": { "source": { "range": { "tab": "s1", "headers": true,
                                        "range": { "r0": 0, "c0": 0, "r1": 3, "c1": 1 } } },
                 "viz_type": "bar", "filters": [],
                 "params": { "version": 2, "settings": {}, "spec": {
                     "metrics": [], "dimensions": [], "columns": [], "filters": [], "orderby": [],
                     "row_limit": 1000, "rollup_groups": [], "temporal_units": {} } } }
    })
}

fn with(mut v: Value, key: &str, value: Value) -> Value {
    v[key] = value;
    v
}

fn own_sheet(id: &str) -> Value {
    with(
        with(chart(id), "fill_sheet", json!(true)),
        "home",
        json!({ "tab": "s1", "anchor": { "r": 2, "c": 6 } }),
    )
}

fn sheet(key: &str, objects: Vec<Value>) -> Value {
    let mut t = json!({ "key": key, "name": key, "kind": "sheet", "columns": [], "order": [],
                        "frozen": { "columns": 0 }, "sort": [], "filters": [] });
    if !objects.is_empty() {
        t["objects"] = json!(objects);
    }
    t
}

fn doc(tabs: Vec<Value>) -> WorkbookDoc {
    serde_json::from_value(json!({ "schema": 2, "active_tab": "s1", "tabs": tabs })).unwrap()
}

/// The field and sentence a document with `objects` on its second sheet is refused with.
fn refused(objects: Vec<Value>) -> (String, String) {
    let e = validate(&doc(vec![sheet("s1", vec![]), sheet("s2", objects)]))
        .expect_err("the document is refused");
    (e.field, e.message)
}

// ── a chart on its own sheet ────────────────────────────────────────────────

#[test]
fn an_own_sheet_chart_round_trips_and_a_floating_one_keeps_its_shape() {
    round_trip::<SheetObject>(chart("c1"));
    round_trip::<SheetObject>(own_sheet("c1"));
    round_trip::<ChartHome>(json!({ "tab": "s1", "anchor": { "r": 0, "c": 0 } }));
    // Defaults are read and not written.
    let spelled_out = with(
        with(chart("c1"), "fill_sheet", json!(false)),
        "home",
        Value::Null,
    );
    let read: SheetObject = serde_json::from_value(spelled_out).unwrap();
    assert_eq!(serde_json::to_value(&read).unwrap(), chart("c1"));
}

#[test]
fn documents_without_the_new_fields_keep_their_bytes() {
    let raw = r#"{"schema":2,"tabs":[{"key":"s1","name":"Sales","kind":"sheet","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[],"objects":[{"type":"chart","id":"c1","name":"Revenue","anchor":{"r":2,"c":6},"px":{"w":480,"h":300},"viz":{"source":{"tab":"o1"},"viz_type":"bar","params":{"version":2},"filters":[]}}]}],"active_tab":"s1"}"#;
    let read: WorkbookDoc = serde_json::from_str(raw).unwrap();
    assert_eq!(serde_json::to_string(&read).unwrap(), raw);
}

#[test]
fn a_bad_home_names_its_path() {
    for (home, field) in [
        (json!({ "anchor": { "r": 0, "c": 0 } }), "o.home"),
        (json!({ "tab": "s1" }), "o.home"),
        (
            json!({ "tab": "s1", "anchor": { "r": -1, "c": 0 } }),
            "o.home.anchor.r",
        ),
        (json!("s1"), "o.home"),
    ] {
        let object = with(own_sheet("c1"), "home", home.clone());
        let e = check_object_json(&object, "o").expect_err("a bad home");
        assert_eq!(e.field, field, "{home}: {}", e.message);
    }
    check_object_json(&own_sheet("c1"), "o").unwrap();
}

#[test]
fn a_filling_chart_is_alone_on_its_sheet() {
    validate(&doc(vec![
        sheet("s1", vec![]),
        sheet("s2", vec![own_sheet("c1")]),
    ]))
    .expect("alone");
    let table = json!({ "type": "table", "id": "o1", "name": "Orders", "anchor": { "r": 0, "c": 0 },
        "size": { "rows": 5, "cols": 2 },
        "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                    "sql": "SELECT 1" } });
    let filling_table = with(table.clone(), "fill_sheet", json!(true));
    for (at, objects) in [
        (0, vec![own_sheet("c1"), chart("c2")]),
        (1, vec![chart("c2"), own_sheet("c1")]),
        (0, vec![own_sheet("c1"), own_sheet("c2")]),
        (1, vec![table, own_sheet("c1")]),
        (1, vec![filling_table, own_sheet("c1")]),
    ] {
        assert_eq!(
            refused(objects),
            (
                format!("tabs[1].objects[{at}].fill_sheet"),
                "A chart that fills its sheet must be alone on it".into()
            )
        );
    }
}

#[test]
fn home_goes_only_with_fill_sheet_and_may_name_a_deleted_sheet() {
    let home = |tab: &str, r: u32, c: u32| json!({ "tab": tab, "anchor": { "r": r, "c": c } });
    let (field, message) = refused(vec![with(chart("c1"), "home", home("s1", 0, 0))]);
    assert_eq!(field, "tabs[1].objects[0].home");
    assert_eq!(message, "Only a chart that fills its sheet has a `home`");
    for (bad, field) in [
        (home("Not A Key", 0, 0), "home.tab"),
        (home("s1", 100_000, 0), "home.anchor"),
        (home("s1", 0, 702), "home.anchor"),
    ] {
        let got = refused(vec![with(own_sheet("c1"), "home", bad)]);
        assert_eq!(got.0, format!("tabs[1].objects[0].{field}"));
    }
    for tab in ["s1", "gone"] {
        let c = with(own_sheet("c1"), "home", home(tab, 99_999, 701));
        validate(&doc(vec![sheet("s1", vec![]), sheet("s2", vec![c])])).expect(tab);
    }
    let mut homeless = own_sheet("c1");
    homeless.as_object_mut().unwrap().remove("home");
    validate(&doc(vec![sheet("s1", vec![]), sheet("s2", vec![homeless])])).expect("no home");
}

// ── ops ─────────────────────────────────────────────────────────────────────

#[test]
fn the_new_ops_round_trip() {
    round_trip::<ApplyOpsRequest>(json!({ "session": null, "ops": [
        { "op": "object_order", "tab": "s1", "id": "c1", "index": 0 },
        { "op": "object_order", "id": "c1", "index": 4294967295u32 },
        { "op": "object_move", "id": "c1", "anchor": { "r": 0, "c": 0 }, "to_tab": "s2", "index": 3 },
        { "op": "object_move", "id": "c1", "anchor": { "r": 0, "c": 0 }, "to_tab": null }
    ] }));
}

#[test]
fn a_place_in_the_list_is_a_number_from_zero() {
    for op in [
        json!({ "op": "object_order", "id": "c1", "index": -1 }),
        json!({ "op": "object_order", "id": "c1", "index": 1.5 }),
        json!({ "op": "object_order", "id": "c1", "index": null }),
        json!({ "op": "object_order", "id": "c1" }),
        json!({ "op": "object_order", "index": 0 }),
        json!({ "op": "object_move", "id": "c1", "anchor": { "r": 0, "c": 0 }, "index": -1 }),
    ] {
        let e = ApplyOpsRequest::parse(json!({ "ops": [op] })).expect_err("refused");
        assert!(e.field.starts_with("ops[0]"), "{op}: {}", e.field);
    }
}

// ── headers ─────────────────────────────────────────────────────────────────

#[test]
fn a_header_always_has_the_chart_fields() {
    let old =
        json!({ "id": "o1", "type": "table", "name": "Orders", "anchor": { "r": 0, "c": 0 } });
    let h: ObjectHeader = serde_json::from_value(old).unwrap();
    let v = serde_json::to_value(&h).unwrap();
    for (key, empty) in [
        ("px", Value::Null),
        ("fill_sheet", json!(false)),
        ("viz_type", Value::Null),
    ] {
        assert_eq!(v.get(key), Some(&empty), "{key}: {v}");
    }
}

#[test]
fn the_openapi_fragment_has_the_contract() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let schemas = &api["components"]["schemas"];
    assert!(schemas["ChartHome"].is_object());
    let required = schemas["ObjectHeader"]["required"].to_string();
    for key in ["px", "fill_sheet", "viz_type"] {
        assert!(
            required.contains(&format!("\"{key}\"")),
            "{key}: {required}"
        );
    }
    let post = &api["paths"]["/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells"]["post"]["responses"];
    // The eight sheet ops are built; the only 501 left is an edit of an old `base_rev` that
    // cannot be moved yet, and no op schema names `not_implemented` any more.
    assert_eq!(
        post["501"]["description"],
        "`not_implemented`: where the workbook is edited together, an op that cannot yet be moved past what others changed since `base_rev`, or an `undo` on an old `base_rev`; nothing is written",
        "the 501 names base_rev only"
    );
    let ops = schemas["CellOp"].to_string();
    assert!(!ops.contains("not_implemented"), "{ops}");
    let put = api["paths"]["/api/v1/ws/{ws}/sheets/{id}"]["put"]["responses"]["400"].to_string();
    for sentence in [
        egret_sheets::sheet::charts::MUST_BE_ALONE,
        egret_sheets::sheet::charts::NEEDS_EMPTY_SHEET,
    ] {
        assert!(put.contains(sentence), "{sentence}: {put}");
    }
}
