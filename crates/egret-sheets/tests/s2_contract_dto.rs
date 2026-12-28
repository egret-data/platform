//! S2 B1 edge cases for the frozen wire types (spec 2026-12-22-r5-sheets-s2-design.md §5,
//! §5.1, §6.3, §7.2). Every literal here is hand-written JSON, never produced from the structs,
//! so a renamed field or tag fails here rather than round-tripping silently.

use egret_sheets::doc;
use egret_sheets::{
    ApplyOpsRequest, Cell, CellOp, CellRange, ClearWhat, CopyMode, HAlign, StylePatch, TabKind,
    CELL_OP_TAGS, MAX_OPS_PER_REQUEST,
};
use serde_json::{json, Value};

/// One hand-written literal per spec §6.3 row, in table order.
fn every_op_literal() -> Vec<Value> {
    vec![
        json!({ "op": "set", "r": 0, "c": 1, "input": "=A1*2" }),
        json!({ "op": "set_range", "tab": "t2", "r": 3, "c": 0,
                "inputs": [["Region", "Revenue"], ["EU", "12"]], "from_data_tab": "t1" }),
        json!({ "op": "set_all", "range": { "r0": 0, "c0": 0, "r1": 4, "c1": 0 }, "input": "=B1" }),
        json!({ "op": "copy", "src": { "tab": "t2", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 } },
                "dst": { "r0": 5, "c0": 5, "r1": 8, "c1": 6 }, "mode": "formulas" }),
        json!({ "op": "move", "src": { "tab": "t2", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 2 } },
                "dst": { "r": 10, "c": 3 } }),
        json!({ "op": "fill", "src": { "r0": 0, "c0": 0, "r1": 1, "c1": 0 },
                "dst": { "r0": 2, "c0": 0, "r1": 9, "c1": 0 }, "series": true }),
        json!({ "op": "clear", "range": { "r0": 1, "c0": 1, "r1": 2, "c1": 2 }, "what": "formats" }),
        json!({ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 3 },
                "style": { "num_fmt": "#,##0.00", "b": true, "h": null } }),
        json!({ "op": "insert_rows", "at": 4, "count": 2 }),
        json!({ "op": "delete_rows", "at": 4, "count": 1 }),
        json!({ "op": "insert_cols", "tab": "t3", "at": 0, "count": 3 }),
        json!({ "op": "delete_cols", "at": 2, "count": 1 }),
        json!({ "op": "resize", "cols": { "0": 140 }, "rows": { "4": 0 } }),
        json!({ "op": "freeze", "rows": 1, "columns": 0 }),
        // G7a (spec 2026-12-23-r5-sheets-grid-first-ui.md §12), appended after `freeze`.
        json!({ "op": "borders", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 }, "preset": "outer",
                "side": { "color": "#000000", "style": "thin" } }),
        json!({ "op": "merge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 }, "mode": "all" }),
        json!({ "op": "unmerge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 } }),
        json!({ "op": "object_insert", "object": { "type": "chart", "id": "o3", "name": "Chart 1", "anchor": { "r": 1, "c": 7 }, "px": { "w": 640, "h": 360 }, "viz": { "source": { "tab": "t1" }, "viz_type": "bar", "params": {}, "filters": [] } } }),
        json!({ "op": "object_move", "id": "o3", "anchor": { "r": 4, "c": 4 }, "to_tab": null }),
        json!({ "op": "object_order", "id": "o3", "index": 0 }),
        json!({ "op": "object_resize", "id": "o3", "size": null, "px": { "w": 480, "h": 300 } }),
        json!({ "op": "object_update", "object": { "type": "chart", "id": "o3", "name": "Chart 1", "anchor": { "r": 1, "c": 7 }, "px": { "w": 640, "h": 360 }, "viz": { "source": { "tab": "t1" }, "viz_type": "bar", "params": {}, "filters": [] } } }),
        json!({ "op": "object_delete", "id": "o3" }),
        // S5 B6: the end of an inverse that moved comment threads.
        json!({ "op": "comment_attach", "tab": "t3", "items": [
            { "thread": "6d1f0c3e-2b7a-4c55-9a1e-0f3b8c2d4e5f", "r": 4, "c": 2 },
            { "thread": "7e2a1d4f-3c8b-4d66-8b2f-1a4c9d3e5f60", "r": 7, "c": null } ] }),
        // G4 T3.
        json!({ "op": "pivot_toggle", "tab": "t3", "id": "o2", "at": { "r": 2, "c": 0 } }),
        // G6 (plan 2026-12-25-r5-sheets-g6-extract-functions-plan.md).
        json!({ "op": "extract", "object": "o1", "source_session": "v1.a.b", "review": "r1",
                "at": { "r": 0, "c": 5 }, "header": true, "link": false, "skip_columns": ["a"],
                "accept_unknown": ["b"] }),
        json!({ "op": "extract_update", "id": "x1", "source_session": null, "review": "r1",
                "skip_columns": [], "accept_unknown": [] }),
        json!({ "op": "extract_unlink", "id": "x1" }),
        json!({ "op": "extract_relink", "seal": "s" }),
        json!({ "op": "explode", "object": "o1", "source_session": null, "review": "r1",
                "header": false, "skip_columns": [], "accept_unknown": [] }),
        // G7b (plan 2026-12-25-r5-sheets-g7b-format-plan.md): rules and alternating colours.
        json!({ "op": "cond_insert", "at": 0, "rule": { "id": "cf_1", "target": { "kind": "cells",
                "ranges": [{ "r0": 0, "c0": 3, "r1": 9, "c1": 3 }] }, "when": { "kind": "number", "op": "gt",
                "a": "50000" }, "style": { "fill": "#fde2e1" }, "stop": true } }),
        json!({ "op": "cond_update", "object": "o1", "rule": { "id": "cf_2", "target": { "kind": "columns",
                "columns": ["amount"] }, "when": { "kind": "not_empty" }, "style": { "b": true } } }),
        json!({ "op": "cond_delete", "id": "cf_1" }),
        json!({ "op": "cond_move", "tab": "t3", "id": "cf_1", "to": 2 }),
        json!({ "op": "band_set", "band": { "id": "b1", "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 3 },
                "header": "#111827", "first": "#ffffff", "second": "#f3f4f6" } }),
        json!({ "op": "band_delete", "id": "b1" }),
        // Co-editing (plan 2026-12-28-r5-sheets-coedit-plan.md, T1b).
        json!({ "op": "tab_insert", "key": "s3", "name": "Sheet 3", "index": 2, "content": "sha256:00" }),
        json!({ "op": "tab_duplicate", "from": "s1", "key": "s4", "name": "Copy", "ids": { "o1": "o9" } }),
        json!({ "op": "tab_rename", "key": "s4", "name": "Costs" }),
        json!({ "op": "tab_move", "key": "s4", "index": 0 }),
        json!({ "op": "tab_delete", "key": "s4" }),
        json!({ "op": "tab_restore", "key": "s4", "seq": 4182 }),
        json!({ "op": "chart_own_sheet", "id": "o3", "key": "s5", "name": "Chart 1" }),
        json!({ "op": "chart_move_back", "id": "o3", "to_tab": "s1", "anchor": { "r": 1, "c": 7 } }),
    ]
}

#[test]
fn every_cell_op_round_trips_from_a_hand_written_literal() {
    let literals = every_op_literal();
    let tags: Vec<&str> = literals.iter().map(|l| l["op"].as_str().unwrap()).collect();
    assert_eq!(tags, CELL_OP_TAGS, "one literal per spec §6.3 op, in order");
    for literal in literals {
        let op: CellOp = serde_json::from_value(literal.clone())
            .unwrap_or_else(|e| panic!("{literal} does not parse: {e}"));
        assert_eq!(
            serde_json::to_value(&op).unwrap(),
            literal,
            "{op:?} does not re-serialise to its literal"
        );
    }
}

#[test]
fn cell_op_fields_land_where_the_spec_puts_them() {
    let ops: Vec<CellOp> = every_op_literal()
        .into_iter()
        .map(|l| serde_json::from_value(l).unwrap())
        .collect();
    assert_eq!(
        ops[2],
        CellOp::SetAll {
            tab: None,
            range: CellRange {
                r0: 0,
                c0: 0,
                r1: 4,
                c1: 0
            },
            input: "=B1".into(),
        }
    );
    assert!(matches!(
        &ops[3],
        CellOp::Copy { mode: CopyMode::Formulas, src, dst, .. }
            if src.tab == "t2" && dst.r1 == 8 && dst.c1 == 6
    ));
    assert!(matches!(
        &ops[6],
        CellOp::Clear {
            what: ClearWhat::Formats,
            ..
        }
    ));
    assert!(matches!(
        &ops[1],
        CellOp::SetRange { tab: Some(t), from_data_tab: Some(d), .. } if t == "t2" && d == "t1"
    ));
}

#[test]
fn style_patch_tells_absent_from_null() {
    let patch: StylePatch = serde_json::from_value(json!({ "b": true, "h": null })).unwrap();
    assert_eq!(patch.b, Some(Some(true)), "a value sets the field");
    assert_eq!(patch.h, Some(None), "null resets the field");
    assert_eq!(patch.num_fmt, None, "an absent field is kept");
    assert_eq!(patch.i, None);
    assert_eq!(
        serde_json::to_value(&patch).unwrap(),
        json!({ "b": true, "h": null })
    );
    let right: StylePatch = serde_json::from_value(json!({ "h": "right" })).unwrap();
    assert_eq!(right.h, Some(Some(HAlign::Right)));
}

#[test]
fn an_unknown_op_is_invalid_input_naming_its_index() {
    let err = ApplyOpsRequest::parse(json!({
        "session": null,
        "ops": [{ "op": "swap", "r": 0, "c": 0 }]
    }))
    .expect_err("an unknown op is refused");
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(err.field, "ops[0].op");
    assert!(err.message.contains("swap"), "{}", err.message);

    let err = ApplyOpsRequest::parse(json!({
        "ops": [{ "op": "set", "r": 0, "c": 0, "input": "1" }, { "r": 0 }]
    }))
    .expect_err("a missing op is refused");
    assert_eq!(err.field, "ops[1].op");
}

#[test]
fn a_known_op_with_a_bad_field_names_the_field_path() {
    let err = ApplyOpsRequest::parse(json!({
        "ops": [{ "op": "set", "r": -1, "c": 0, "input": "1" }]
    }))
    .expect_err("a negative row is refused");
    assert_eq!(err.code(), "invalid_input");
    assert!(err.field.starts_with("ops[0]"), "{}", err.field);
}

fn set_ops(n: usize) -> Value {
    let ops: Vec<Value> = (0..n)
        .map(|i| json!({ "op": "set", "r": i, "c": 0, "input": "1" }))
        .collect();
    json!({ "session": "s", "ops": ops })
}

#[test]
fn apply_ops_takes_at_most_500_ops() {
    assert_eq!(MAX_OPS_PER_REQUEST, 500);
    let ok = ApplyOpsRequest::parse(set_ops(500)).expect("500 ops is the boundary");
    assert_eq!(ok.ops.len(), 500);
    assert_eq!(ok.session.as_deref(), Some("s"));

    let err = ApplyOpsRequest::parse(set_ops(501)).expect_err("501 ops is refused");
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(err.field, "ops");

    let err = ApplyOpsRequest::parse(set_ops(0)).expect_err("an empty edit is refused");
    assert_eq!(err.field, "ops");
}

/// An S1 document in its stored, compact form (struct field order, no S2 fields).
const S1_DOC: &str = r#"{"schema":1,"tabs":[{"key":"t1","name":"Orders","kind":"data","source":{"type":"table","database_id":"00000000-0000-0000-0000-000000000001","catalog":"iceberg","schema":"sales","table":"orders"},"columns":[{"id":"l_orderkey","label":null,"hidden":false,"width":120,"format":{"kind":"number","decimals":0,"thousands":true}}],"order":["l_orderkey"],"frozen":{"columns":1},"sort":[{"column":"l_shipdate","dir":"desc"}],"filters":[{"column":"l_returnflag","op":"in","values":["R","A"]}]}],"active_tab":"t1"}"#;

#[test]
fn an_s1_doc_without_s2_fields_re_serialises_byte_identical() {
    let parsed = doc::parse(serde_json::from_str(S1_DOC).unwrap()).expect("S1 doc parses");
    let tab = &parsed.tabs[0];
    assert!(tab.calculated.is_empty());
    assert_eq!(tab.content, None);
    assert!(tab.source.is_some());
    assert_eq!(serde_json::to_string(&parsed).unwrap(), S1_DOC);
}

#[test]
fn a_sheet_tab_without_source_parses() {
    let value = json!({
        "schema": 1,
        "tabs": [
            { "key": "t1", "name": "Sales", "kind": "data",
              "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                          "sql": "SELECT 1" },
              "calculated": [{ "id": "c_net", "name": "Net", "formula": "=[@Revenue]-[@Cost]" }] },
            { "key": "t2", "name": "Summary", "kind": "sheet", "content": "sha256:9f2c" }
        ],
        "active_tab": "t2"
    });
    let parsed = doc::parse(value).expect("a doc with a sheet tab parses");
    assert_eq!(parsed.tabs[1].kind, TabKind::Sheet);
    assert_eq!(parsed.tabs[1].source, None);
    assert_eq!(parsed.tabs[1].content.as_deref(), Some("sha256:9f2c"));
    assert_eq!(parsed.tabs[0].calculated[0].id, "c_net");
    assert_eq!(parsed.tabs[0].calculated[0].formula, "=[@Revenue]-[@Cost]");
    let out = serde_json::to_value(&parsed).unwrap();
    assert!(out["tabs"][1].get("source").is_none(), "{out}");
    assert!(out["tabs"][1].get("calculated").is_none(), "{out}");
}

#[test]
fn source_is_required_iff_the_tab_is_data() {
    let data_without_source = json!({
        "schema": 1,
        "tabs": [{ "key": "t1", "name": "Sales", "kind": "data" }],
        "active_tab": "t1"
    });
    let err = doc::parse(data_without_source).expect_err("a data tab needs a source");
    assert_eq!(err.field, "tabs[0].source");

    let sheet_with_source = json!({
        "schema": 1,
        "tabs": [{ "key": "t1", "name": "S", "kind": "sheet",
                   "source": { "type": "dataset", "dataset_id": "00000000-0000-0000-0000-000000000001" } }],
        "active_tab": "t1"
    });
    let err = doc::parse(sheet_with_source).expect_err("a sheet tab has no source");
    assert_eq!(err.field, "tabs[0].source");

    let sheet_with_calc = json!({
        "schema": 1,
        "tabs": [{ "key": "t1", "name": "S", "kind": "sheet",
                   "calculated": [{ "id": "c_a", "name": "A", "formula": "=1" }] }],
        "active_tab": "t1"
    });
    let err = doc::parse(sheet_with_calc).expect_err("calculated columns are data-tab only");
    assert_eq!(err.field, "tabs[0].calculated");
}

#[test]
fn is_error_is_an_accepted_filter_op() {
    let value = json!({
        "schema": 1,
        "tabs": [{ "key": "t1", "name": "Sales", "kind": "data",
                   "source": { "type": "dataset", "dataset_id": "00000000-0000-0000-0000-000000000001" },
                   "filters": [{ "column": "c_net", "op": "is_error" }] }],
        "active_tab": "t1"
    });
    doc::parse(value).expect("is_error is a known filter op");
}

#[test]
fn error_cell_without_m_serialises_without_m() {
    let cell = Cell::E {
        v: "#DIV/0!".into(),
        m: None,
    };
    assert_eq!(
        serde_json::to_string(&cell).unwrap(),
        r##"{"t":"e","v":"#DIV/0!"}"##
    );
    let with_m: Cell = serde_json::from_value(
        json!({ "t": "e", "v": "#DIV/0!", "m": "Division by zero: Cost is 0" }),
    )
    .unwrap();
    assert_eq!(
        with_m,
        Cell::E {
            v: "#DIV/0!".into(),
            m: Some("Division by zero: Cost is 0".into()),
        }
    );
}

#[test]
fn formula_spans_count_utf16_code_units_from_the_leading_equals() {
    // `😀` is 2 UTF-16 code units (4 bytes, 1 char); `ệ` is 1 code unit (3 bytes, 1 char).
    let formula = "=\"😀ệ\" + #BAD";
    let at = formula.find("#BAD").unwrap();
    let (start, end) = egret_sheets::utf16_span(formula, at..at + "#BAD".len());
    // What the JS editor computes: `formula.indexOf("#BAD")`.
    let js_start = formula[..at].encode_utf16().count() as u32;
    assert_eq!(js_start, 9);
    assert_eq!(
        (start, end),
        (9, 13),
        "UTF-16 units, not chars (8) or bytes (13)"
    );

    let (s0, e0) = egret_sheets::utf16_span(formula, 0..1);
    assert_eq!((s0, e0), (0, 1), "offset 0 is the leading `=`");

    let (s1, e1) = egret_sheets::utf16_span(formula, 2..6);
    assert_eq!((s1, e1), (2, 4), "a span over the emoji is 2 units wide");
}

#[test]
fn every_cell_op_variant_tag_is_in_cell_op_tags() {
    // The schema's `oneOf` is derived from the enum by utoipa, so a new variant shows up here
    // even when nobody adds it to the hand-written list.
    let schema = serde_json::to_value(<CellOp as utoipa::PartialSchema>::schema()).unwrap();
    let tags: Vec<String> = schema["oneOf"]
        .as_array()
        .expect("CellOp is oneOf")
        .iter()
        .map(|v| {
            v["properties"]["op"]["enum"][0]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        tags, CELL_OP_TAGS,
        "CELL_OP_TAGS must list every CellOp variant, in order"
    );
}
