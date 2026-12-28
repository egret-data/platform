//! G2 T1 edge cases for the frozen wire types (plan 2026-12-24-r5-sheets-g2-doc-v3-plan.md T1,
//! spec 2026-12-23-r5-sheets-grid-first-ui.md §5.2). Every literal is hand-written JSON, never
//! produced from the structs, so a renamed field or tag fails here rather than round-tripping
//! silently.

use chrono::{TimeZone, Utc};
use egret_sheets::{
    check_object_json, Anchor, ApplyOpsRequest, ApplyOpsResponse, CellOp, ChartPx, ColumnMeta,
    ObjectHeader, OpenTabResponse, RefreshMode, SheetObject, TabKind, TabObjects, TableSize,
};
use serde_json::{json, Value};

/// A schema-1 S3 doc (data tab + sheet tab): the new `objects` field must not appear.
const S3_DOC: &str = r#"{"schema":1,"tabs":[{"key":"t1","name":"Orders","kind":"data","source":{"type":"table","database_id":"00000000-0000-0000-0000-000000000001","catalog":"iceberg","schema":"sales","table":"orders"},"columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]},{"key":"t2","name":"Plan","kind":"sheet","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]}],"active_tab":"t1"}"#;

fn table_json() -> Value {
    json!({
        "type": "table", "id": "o1", "name": "Orders",
        "anchor": { "r": 0, "c": 0 }, "size": { "rows": 15, "cols": 6 },
        "source": { "type": "table", "database_id": "00000000-0000-0000-0000-000000000001",
                    "catalog": "iceberg", "schema": "sales", "table": "orders" },
        "fill_sheet": false, "columns": [], "order": [], "sort": [], "filters": [],
        "frozen": { "columns": 0 }
    })
}

fn pivot_json() -> Value {
    json!({
        "type": "pivot", "id": "o2", "name": "Pivot 1", "anchor": { "r": 19, "c": 0 },
        "viz": { "source": { "tab": "o1" }, "viz_type": "pivot_table",
                 "params": { "version": 2 }, "filters": [] }
    })
}

fn chart_json() -> Value {
    json!({
        "type": "chart", "id": "o3", "name": "Chart 1", "anchor": { "r": 1, "c": 7 },
        "px": { "w": 640, "h": 360 },
        "viz": { "source": { "pivot": "o2" }, "viz_type": "bar",
                 "params": { "version": 2 }, "filters": [] }
    })
}

#[test]
fn a_schema_1_doc_re_serialises_byte_identical_with_no_objects_key() {
    let tabs: Value = serde_json::from_str(S3_DOC).unwrap();
    let doc: egret_sheets::WorkbookDoc = serde_json::from_value(tabs).unwrap();
    assert_eq!(serde_json::to_string(&doc).unwrap(), S3_DOC);
    assert!(doc.tabs.iter().all(|t| t.objects.is_empty()));
}

#[test]
fn every_object_variant_round_trips_from_a_hand_written_literal() {
    for literal in [table_json(), pivot_json(), chart_json()] {
        let parsed: SheetObject = serde_json::from_value(literal.clone()).expect("parses");
        let back = serde_json::to_value(&parsed).unwrap();
        // Defaults are written out; a pivot's empty `styles` is absent.
        assert_eq!(back, literal);
    }
}

#[test]
fn table_defaults_fill_sheet_to_false_and_drops_empty_calculated() {
    let mut lit = table_json();
    lit.as_object_mut().unwrap().remove("fill_sheet");
    lit.as_object_mut().unwrap().remove("columns");
    let parsed: SheetObject = serde_json::from_value(lit).unwrap();
    let SheetObject::Table {
        fill_sheet, size, ..
    } = &parsed
    else {
        panic!("a table")
    };
    assert!(!fill_sheet);
    assert_eq!(*size, TableSize { rows: 15, cols: 6 });
    let back = serde_json::to_value(&parsed).unwrap();
    assert!(back.get("calculated").is_none(), "{back}");
}

#[test]
fn pivot_extent_is_read_and_dropped() {
    let mut lit = pivot_json();
    lit["extent"] = json!({ "rows": 5, "cols": 3 });
    let parsed: SheetObject = serde_json::from_value(lit).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), pivot_json());
}

#[test]
fn an_unknown_object_type_names_the_type_field() {
    let err = check_object_json(&json!({ "type": "gadget", "id": "o1" }), "objects[0]")
        .expect_err("unknown type");
    assert_eq!(err.field, "objects[0].type", "{err:?}");
    assert!(err.message.contains("gadget"), "{err:?}");
    let err = check_object_json(&json!({ "id": "o1" }), "objects[0]").expect_err("no type");
    assert_eq!(err.field, "objects[0].type", "{err:?}");
}

#[test]
fn a_chart_px_missing_h_names_the_field_path() {
    let mut lit = chart_json();
    lit["px"] = json!({ "w": 640 });
    let err = check_object_json(&lit, "objects[1]").expect_err("h is required");
    assert_eq!(err.field, "objects[1].px", "{err:?}");
    assert!(err.message.contains("`h`"), "{err:?}");
    let mut lit = chart_json();
    lit.as_object_mut().unwrap().remove("px");
    let err = check_object_json(&lit, "objects[1]").expect_err("px is required");
    assert_eq!(err.field, "objects[1].px", "{err:?}");
    for ok in [table_json(), pivot_json(), chart_json()] {
        check_object_json(&ok, "objects[0]").expect("valid shapes pass");
    }
}

#[test]
fn out_of_range_sizes_still_parse_because_validation_is_t2() {
    for (rows, cols) in [(0, 6), (501, 6), (15, 0), (15, 501)] {
        let mut lit = table_json();
        lit["size"] = json!({ "rows": rows, "cols": cols });
        let parsed: SheetObject = serde_json::from_value(lit).expect("DTO stays dumb");
        let SheetObject::Table { size, .. } = parsed else {
            panic!("a table")
        };
        assert_eq!(size, TableSize { rows, cols });
    }
}

#[test]
fn every_object_op_parses_through_apply_ops_request() {
    let body = json!({ "ops": [
        { "op": "object_insert", "object": chart_json() },
        { "op": "object_insert", "tab": "s2", "object": table_json() },
        { "op": "object_move", "id": "o3", "anchor": { "r": 4, "c": 4 } },
        { "op": "object_move", "tab": "s1", "id": "o3", "anchor": { "r": 0, "c": 0 }, "to_tab": "s2" },
        { "op": "object_resize", "id": "o1", "size": { "rows": 40, "cols": 6 } },
        { "op": "object_resize", "id": "o3", "px": { "w": 480, "h": 300 } },
        { "op": "object_update", "object": pivot_json() },
        { "op": "object_delete", "id": "o3" }
    ] });
    let req = ApplyOpsRequest::parse(body).expect("parses");
    assert_eq!(req.ops.len(), 8);
    assert!(matches!(req.ops[0], CellOp::ObjectInsert { tab: None, .. }));
    assert!(matches!(
        &req.ops[3],
        CellOp::ObjectMove { to_tab: Some(t), .. } if t == "s2"
    ));
    assert!(matches!(
        &req.ops[4],
        CellOp::ObjectResize { size: Some(s), px: None, .. } if s.rows == 40
    ));
    assert!(matches!(
        &req.ops[5],
        CellOp::ObjectResize { size: None, px: Some(p), .. } if *p == ChartPx { w: 480, h: 300 }
    ));
    // Round trip: absent options stay absent.
    let v = serde_json::to_value(&req.ops[2]).unwrap();
    assert_eq!(
        v,
        json!({ "op": "object_move", "id": "o3", "anchor": { "r": 4, "c": 4 }, "to_tab": null })
    );
}

#[test]
fn an_unknown_op_tag_still_reports_ops_i_op() {
    for tag in ["object_swap", "object_copy"] {
        let err = ApplyOpsRequest::parse(json!({ "ops": [
            { "op": "object_delete", "id": "o1" }, { "op": tag } ] }))
        .expect_err("unknown");
        assert_eq!(err.field, "ops[1].op", "{tag}");
    }
}

#[test]
fn a_bad_object_inside_an_op_reports_its_path() {
    let mut chart = chart_json();
    chart["px"] = json!({ "w": 640 });
    let err =
        ApplyOpsRequest::parse(json!({ "ops": [ { "op": "object_insert", "object": chart } ] }))
            .expect_err("h required");
    assert_eq!(err.field, "ops[0].object.px", "{err:?}");
    assert!(err.message.contains("`h`"), "{err:?}");
}

fn apply_response() -> ApplyOpsResponse {
    ApplyOpsResponse {
        rev: 2,
        version: 2,
        changed: Vec::new(),
        styles: Vec::new(),
        inverse: Vec::new(),
        rows: 0,
        cols: 0,
        reload: false,
        merges: Vec::new(),
        objects: Vec::new(),
        headers: Vec::new(),
        pivots_pending: false,
        extract: None,
        extracts: Vec::new(),
        cond_formats: Vec::new(),
        banding: Vec::new(),
        dropped: Vec::new(),
        rebased: false,
    }
}

#[test]
fn apply_ops_response_has_no_objects_key_when_nothing_changed() {
    let v = serde_json::to_value(apply_response()).unwrap();
    assert!(v.get("objects").is_none(), "{v}");
}

#[test]
fn apply_ops_response_carries_the_full_object_list_of_a_changed_tab() {
    let mut resp = apply_response();
    resp.objects.push(TabObjects {
        tab: "s1".into(),
        objects: vec![serde_json::from_value(chart_json()).unwrap()],
    });
    let v = serde_json::to_value(&resp).unwrap();
    assert_eq!(v["objects"][0]["tab"], "s1");
    assert_eq!(v["objects"][0]["objects"][0], chart_json());
    // An old client's body (no `objects`) still parses.
    let mut old = serde_json::to_value(apply_response()).unwrap();
    old.as_object_mut().unwrap().remove("objects");
    let _: ApplyOpsResponse = serde_json::from_value(old).unwrap();
}

#[test]
fn open_response_objects_are_skipped_when_empty_and_headers_spell_type() {
    let mut open = OpenTabResponse {
        kind: TabKind::Sheet,
        session: None,
        columns: Vec::<ColumnMeta>::new(),
        data_as_of: Utc.with_ymd_and_hms(2026, 12, 24, 1, 0, 0).unwrap(),
        pinned: false,
        sheet: None,
        viz_source: None,
        stale: Vec::new(),
        warnings: Vec::new(),
        refresh_mode: RefreshMode::OnOpen,
        point_at: None,
        objects: Vec::new(),
        pivots_pending: false,
    };
    assert!(serde_json::to_value(&open)
        .unwrap()
        .get("objects")
        .is_none());
    open.objects.push(ObjectHeader {
        id: "o1".into(),
        kind: "table".into(),
        name: "Orders".into(),
        anchor: Anchor { r: 0, c: 0 },
        footprint: None,
        columns: Vec::new(),
        data_as_of: None,
        pinned: false,
        px: None,
        fill_sheet: false,
        viz_type: None,
        error: None,
        pivot: None,
        cond_formats: Vec::new(),
    });
    let v = serde_json::to_value(&open).unwrap();
    let h = &v["objects"][0];
    assert!(h.get("error").is_none(), "{v}");
    assert_eq!(h["type"], "table", "{v}");
    assert!(h.get("kind").is_none(), "{v}");
    for always in ["footprint", "data_as_of", "columns", "pinned"] {
        assert!(h.as_object().unwrap().contains_key(always), "{always}: {v}");
    }
}

#[test]
fn the_openapi_fragment_lists_the_new_schemas_ops_and_errors() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let schemas = &api["components"]["schemas"];
    for name in [
        "SheetObject",
        "ObjectHeader",
        "TabObjects",
        "Anchor",
        "TableSize",
        "ChartPx",
    ] {
        assert!(schemas.get(name).is_some(), "schema {name} missing");
    }
    assert_eq!(
        schemas["SheetObject"]["discriminator"]["propertyName"], "type",
        "SheetObject discriminator"
    );
    let ops = schemas["CellOp"]["oneOf"].to_string();
    for tag in [
        "object_insert",
        "object_move",
        "object_resize",
        "object_update",
        "object_delete",
    ] {
        assert!(ops.contains(tag), "CellOp lacks {tag}");
    }
    let post = api["paths"]["/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells"]["post"].to_string();
    for code in ["object_overlap", "doc_schema"] {
        assert!(post.contains(code), "409 lacks {code}");
    }
}
