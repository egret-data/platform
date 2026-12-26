//! G4 T3 — the frozen wire shapes of pivot output in cells (plan
//! 2026-12-25-r5-sheets-g4-pivot-cells-plan.md, "Frozen API contract"). Every literal is
//! hand-written JSON, never produced from the structs, so a renamed field or tag fails here.

use egret_sheets::{
    check_object_json, ApplyOpsRequest, ApplyOpsResponse, ObjectHeader, SheetObject,
    VizDrillRequest, WorkbookDoc,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

/// Parses `literal` and writes it back unchanged.
fn round_trip<T: DeserializeOwned + Serialize>(literal: Value) {
    let parsed: T =
        serde_json::from_value(literal.clone()).unwrap_or_else(|e| panic!("{e}: {literal}"));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), literal);
}

fn pivot() -> Value {
    json!({
        "type": "pivot", "id": "p1", "name": "Pivot 1", "anchor": { "r": 19, "c": 0 },
        "viz": { "source": { "tab": "o1" }, "viz_type": "pivot_table",
                 "params": { "version": 2 }, "filters": [] }
    })
}

fn with(mut v: Value, key: &str, value: Value) -> Value {
    v[key] = value;
    v
}

fn op_error(op: Value) -> (String, String) {
    let e = ApplyOpsRequest::parse(json!({ "ops": [{ "op": "unmerge", "range":
        { "r0": 0, "c0": 0, "r1": 0, "c1": 0 } }, op] }))
    .expect_err("the op is refused");
    (e.field, e.message)
}

// ── extent is each viewer's own ─────────────────────────────────────────────

#[test]
fn a_stored_extent_is_read_and_never_written_again() {
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [{
        "key": "s1", "name": "Sales", "kind": "sheet", "columns": [], "order": [],
        "frozen": { "columns": 0 }, "sort": [], "filters": [],
        "objects": [with(pivot(), "extent", json!({ "rows": 40, "cols": 6 }))] }] });
    let read: WorkbookDoc = serde_json::from_value(doc.clone()).expect("a G2 document reads");
    let mut want = doc;
    want["tabs"][0]["objects"][0] = pivot();
    assert_eq!(serde_json::to_value(&read).unwrap(), want);
}

#[test]
fn a_clients_extent_is_dropped_whatever_it_holds() {
    for extent in [
        json!({ "rows": 40, "cols": 6 }),
        json!({ "rows": -1 }),
        json!("all"),
        Value::Null,
    ] {
        let object = with(pivot(), "extent", extent.clone());
        check_object_json(&object, "tabs[0].objects[0]").expect("not an error in a PUT");
        for op in ["object_insert", "object_update"] {
            let req = ApplyOpsRequest::parse(json!({ "ops": [{ "op": op, "object": object }] }))
                .unwrap_or_else(|e| panic!("{op} {extent}: {e:?}"));
            let back = serde_json::to_value(&req).unwrap();
            assert_eq!(back["ops"][0]["object"], pivot(), "{op} {extent}");
        }
    }
}

#[test]
fn documents_without_the_new_fields_keep_their_bytes() {
    let raw = r#"{"schema":2,"tabs":[{"key":"s1","name":"Sales","kind":"sheet","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[],"objects":[{"type":"pivot","id":"p1","name":"Pivot 1","anchor":{"r":19,"c":0},"viz":{"source":{"tab":"o1"},"viz_type":"pivot_table","params":{"version":2},"filters":[]}}]}],"active_tab":"s1"}"#;
    let doc: WorkbookDoc = serde_json::from_str(raw).unwrap();
    assert_eq!(serde_json::to_string(&doc).unwrap(), raw);
}

// ── styles per part ─────────────────────────────────────────────────────────

#[test]
fn part_styles_round_trip() {
    round_trip::<SheetObject>(with(
        pivot(),
        "styles",
        json!([
            { "part": "header", "metric": null, "style": { "b": true } },
            { "part": "row_labels", "metric": null, "style": { "fill": "#ffeeaa" } },
            { "part": "values", "metric": "sum:amount", "style": { "num_fmt": "0.00" } },
            { "part": "values", "metric": null, "style": { "i": null } },
            { "part": "subtotal", "metric": null, "style": {} },
            { "part": "grand_total", "metric": null, "style": { "b": true } }
        ]),
    ));
    // `metric` may be left out; empty styles are not written.
    let short = with(
        pivot(),
        "styles",
        json!([{ "part": "header", "style": {} }]),
    );
    let read: SheetObject = serde_json::from_value(short).unwrap();
    let back = serde_json::to_value(&read).unwrap();
    assert_eq!(back["styles"][0]["part"], "header", "{back}");
    let none: SheetObject = serde_json::from_value(with(pivot(), "styles", json!([]))).unwrap();
    assert_eq!(serde_json::to_value(&none).unwrap(), pivot());
}

#[test]
fn a_bad_part_style_names_its_path() {
    let cases = [
        (
            json!([{ "part": "header", "style": {} }, { "part": "footer", "style": {} }]),
            "styles[1].part",
        ),
        (
            json!([{ "part": "header", "metric": "sum:amount", "style": {} }]),
            "styles[0].metric",
        ),
        (
            json!([{ "part": "grand_total", "metric": "", "style": {} }]),
            "styles[0].metric",
        ),
        (json!([{ "style": {} }]), "styles[0]"),
        (
            json!([{ "part": "values", "style": { "b": "yes" } }]),
            "styles[0].style.b",
        ),
        (json!({ "part": "header" }), "styles"),
    ];
    for (styles, at) in cases {
        let object = with(pivot(), "styles", styles);
        let e = check_object_json(&object, "tabs[0].objects[2]").expect_err(at);
        assert_eq!(e.field, format!("tabs[0].objects[2].{at}"), "{e:?}");
        let (field, _) = op_error(json!({ "op": "object_insert", "object": object }));
        assert_eq!(field, format!("ops[1].object.{at}"));
    }
}

// ── headers, responses ──────────────────────────────────────────────────────

fn header(pivot: Value) -> Value {
    json!({ "id": "p1", "type": "pivot", "name": "Pivot 1", "anchor": { "r": 19, "c": 0 },
            "footprint": { "r0": 19, "c0": 0, "r1": 58, "c1": 5 }, "columns": [],
            "data_as_of": null, "pinned": false, "px": null, "fill_sheet": false,
            "viz_type": null, "pivot": pivot })
}

#[test]
fn a_header_carries_the_viewers_pivot() {
    round_trip::<ObjectHeader>(header(Value::Null));
    round_trip::<ObjectHeader>(header(json!({
        "state": "ok", "message": null, "code": null, "extent": { "rows": 40, "cols": 6 },
        "header_rows": 2, "label_cols": 1, "toggles": [{ "r": 2, "c": 0, "collapsed": true }],
        "warnings": ["Some values are masked for you"], "masked_fields": ["amount"],
        "data_as_of": "2026-12-25T01:00:00Z"
    })));
    for state in [
        "empty",
        "pending",
        "ok",
        "blocked",
        "too_many_cells",
        "error",
    ] {
        round_trip::<ObjectHeader>(header(json!({
            "state": state, "message": "m", "code": "source_forbidden", "extent": null,
            "header_rows": 0, "label_cols": 0, "toggles": [], "warnings": [],
            "masked_fields": [], "data_as_of": null
        })));
    }
    assert!(serde_json::from_value::<ObjectHeader>(header(json!({ "state": "ready" }))).is_err());
    // A header from before G4 has no `pivot` and still reads.
    let mut old = header(Value::Null);
    old.as_object_mut().unwrap().remove("pivot");
    serde_json::from_value::<ObjectHeader>(old).expect("an old header reads");
}

#[test]
fn an_edit_answers_with_headers_only_when_it_has_some() {
    let bare = json!({ "rev": 2, "version": 2, "changed": [], "styles": [], "inverse": [],
                       "rows": 0, "cols": 0, "reload": false });
    round_trip::<ApplyOpsResponse>(bare.clone());
    round_trip::<ApplyOpsResponse>(with(bare, "headers", json!([header(Value::Null)])));
}

// ── exactly one of two ──────────────────────────────────────────────────────

#[test]
fn a_pivot_toggle_names_a_cell_or_a_key_never_both_or_neither() {
    for op in [
        json!({ "op": "pivot_toggle", "id": "p1", "at": { "r": 2, "c": 0 } }),
        json!({ "op": "pivot_toggle", "tab": "s1", "id": "p1", "key": "0123456789abcdef" }),
    ] {
        let req = ApplyOpsRequest::parse(json!({ "ops": [op] })).expect("one of the two");
        assert_eq!(serde_json::to_value(&req).unwrap()["ops"][0], op);
    }
    for op in [
        json!({ "op": "pivot_toggle", "id": "p1" }),
        json!({ "op": "pivot_toggle", "id": "p1", "at": null, "key": null }),
        json!({ "op": "pivot_toggle", "id": "p1", "at": { "r": 2, "c": 0 }, "key": "0123456789abcdef" }),
    ] {
        assert_eq!(op_error(op).0, "ops[1].at");
    }
    let (field, message) = op_error(json!({ "op": "pivot_toggle", "at": { "r": 2, "c": 0 } }));
    assert!(message.contains("`id`"), "{field}: {message}");
}

#[test]
fn a_drill_reads_by_keys_or_by_cell() {
    round_trip::<VizDrillRequest>(json!({ "session": "s", "cell": { "region": null } }));
    // No key at all is the grand total, not a missing `cell`.
    round_trip::<VizDrillRequest>(json!({ "session": "s", "cell": {} }));
    round_trip::<VizDrillRequest>(json!({ "session": "s", "at": { "r": 3, "c": 2 } }));
}

// ── the document of the API ─────────────────────────────────────────────────

#[test]
fn the_openapi_document_names_the_contract() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let schemas = &api["components"]["schemas"];
    for name in [
        "PivotPart",
        "PivotPartStyle",
        "PivotState",
        "PivotView",
        "PivotExtent",
        "PivotToggleCell",
        "PivotsRunRequest",
        "PivotsRunResponse",
    ] {
        assert!(schemas.get(name).is_some(), "schema {name} missing");
    }
    assert!(!schemas["SheetObject"].to_string().contains("\"extent\""));
    assert!(schemas["CellOp"].to_string().contains("pivot_toggle"));
    let props = |name: &str| schemas[name]["properties"].clone();
    assert!(props("ObjectHeader").get("pivot").is_some());
    assert!(props("ApplyOpsResponse").get("headers").is_some());
    assert!(props("VizDrillRequest").get("at").is_some());
    let run = &api["paths"]["/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/pivots/run"]["post"];
    for (status, code) in [
        ("200", ""),
        ("400", "invalid_input"),
        ("401", ""),
        ("403", "session_forbidden"),
        ("404", ""),
        ("410", "session_expired"),
        ("503", "sheet_eval_timeout"),
    ] {
        let d = run["responses"][status]["description"].as_str();
        assert!(
            d.is_some_and(|d| d.contains(code)),
            "{status} {code}: {run}"
        );
    }
    let said = api.to_string();
    for sentence in [
        "Too many cells; add a filter",
        "This pivot needs A1:F40, but B12 is not empty. Clear those cells or move the pivot.",
        "This pivot needs A1:F40, which overlaps the table \\\"Orders\\\" (D1:H17). Move one of them.",
        "This pivot needs 812 columns; a sheet has 702. Add a filter or move a field to Rows.",
        "That would overlap the pivot \\\"Pivot 1\\\" (A1:F40). Move the pivot or pick another place.",
    ] {
        assert!(said.contains(sentence), "{sentence}");
    }
}
