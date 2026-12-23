//! G7a T1 — contract for Excel-style cell formatting (plan 2026-12-24-r5-sheets-g7a-format-plan.md
//! T1, spec 2026-12-23-r5-sheets-grid-first-ui.md §12). Every literal is hand-written JSON, never
//! produced from the structs, so a renamed field or tag fails here rather than round-tripping.

mod g7a_common;

use axum::http::StatusCode;
use egret_sheets::sheet::content::{canonical_bytes, canonicalise, hash, Grid, SheetContent};
use egret_sheets::{
    openapi, ApplyOpsRequest, ApplyOpsResponse, BorderPreset, BorderSide, BorderStyle,
    BordersPatch, CellOp, CellRange, CopyMode, MergeMode, SheetSnapshot, StylePatch, TabMerges,
    VAlign, Wrap,
};
use serde_json::{json, Value};

use g7a_common::{etag_of, fixture, get, one_sheet_workbook, open, ops};

/// An S3 sheet tab as `Grid::to_content` wrote it before G7a: a bold header, a right-aligned
/// number format, a column width, a row height and a frozen row. Style ids are the sha256-derived
/// ids of `{"b":true,"id":0}` and `{"h":"right","id":0,"num_fmt":"#,##0.00"}`.
const S3_CONTENT: &str = r##"{"cells":[[0,0,"Region",1314100592],[1,1,"12",1075180063],[2,1,"=SUM(B2)",1075180063]],"col_widths":{"0":140},"cols":26,"frozen":{"columns":0,"rows":1},"row_heights":{"3":32},"rows":1000,"styles":[{"id":0},{"h":"right","id":1075180063,"num_fmt":"#,##0.00"},{"b":true,"id":1314100592}]}"##;

fn parse_content(s: &str) -> SheetContent {
    serde_json::from_str(s).expect("content parses")
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

// ── (a) old content ──────────────────────────────────────────────────────────

#[test]
fn old_content_is_byte_identical() {
    let before = parse_content(S3_CONTENT);
    let again = canonicalise(&before).expect("canonicalises");
    assert_eq!(
        String::from_utf8(canonical_bytes(&again)).unwrap(),
        S3_CONTENT,
        "old content must re-canonicalise byte for byte"
    );
    assert_eq!(hash(&again), hash(&before));
    let ids: Vec<u32> = again.styles.iter().map(|s| s.id).collect();
    assert_eq!(ids, vec![0, 1_075_180_063, 1_314_100_592]);
    let cell_ids: Vec<u32> = again.cells.iter().map(|c| c.3).collect();
    assert_eq!(cell_ids, vec![1_314_100_592, 1_075_180_063, 1_075_180_063]);
}

#[test]
fn a_default_cell_style_carries_no_new_keys_on_the_wire() {
    let g = Grid::from_content(&parse_content(S3_CONTENT)).unwrap();
    let table = g.style_table();
    let bold = serde_json::to_value(table[&1_314_100_592].api(1_314_100_592)).unwrap();
    assert_eq!(
        bold,
        json!({ "id": 1_314_100_592, "num_fmt": null, "b": true, "i": false, "u": false, "h": null })
    );
}

// ── (b) every new field round-trips and changes the id ───────────────────────

fn styled(style: Value) -> SheetContent {
    let mut style = style;
    style["id"] = json!(5);
    parse_content(
        &json!({ "rows": 1000, "cols": 26, "cells": [[1, 1, "x", 5]],
                 "styles": [{ "id": 0 }, style] })
        .to_string(),
    )
}

fn every_new_field() -> Value {
    json!({
        "b": true,
        "borders": {
            "bottom": { "color": "#000000", "style": "double" },
            "top": { "color": "#112233", "style": "thin" }
        },
        "color": "#ff0000",
        "fill": "#00ff00",
        "font": "Georgia",
        "size": 14,
        "strike": true,
        "v": "middle",
        "wrap": "clip"
    })
}

#[test]
fn a_style_with_every_new_field_round_trips_and_fill_changes_its_id() {
    let c = canonicalise(&styled(every_new_field())).unwrap();
    assert_eq!(c.styles.len(), 2, "{:?}", c.styles);
    let id = c.styles[1].id;
    assert_ne!(id, 5, "ids are derived, not copied");
    let mut expected = every_new_field();
    expected["id"] = json!(id);
    assert_eq!(
        serde_json::to_value(&c.styles[1]).unwrap(),
        expected,
        "stored style keeps every field"
    );
    // Stored keys are alphabetical (canonical JSON).
    let text = String::from_utf8(canonical_bytes(&c)).unwrap();
    let style_text = text.split("\"styles\":").nth(1).unwrap();
    assert!(
        style_text.contains(&format!(
            r##"{{"b":true,"borders":{{"bottom":{{"color":"#000000","style":"double"}},"top":{{"color":"#112233","style":"thin"}}}},"color":"#ff0000","fill":"#00ff00","font":"Georgia","id":{id},"size":14,"strike":true,"v":"middle","wrap":"clip"}}"##
        )),
        "{style_text}"
    );
    // Same bytes again.
    assert_eq!(
        canonical_bytes(&canonicalise(&c).unwrap()),
        canonical_bytes(&c)
    );

    let mut no_fill = every_new_field();
    no_fill.as_object_mut().unwrap().remove("fill");
    let c2 = canonicalise(&styled(no_fill)).unwrap();
    assert_ne!(c2.styles[1].id, id, "fill is part of the derived id");

    // API shape of the same style.
    let g = Grid::from_content(&c).unwrap();
    let api = serde_json::to_value(g.style_table()[&id].api(id)).unwrap();
    assert_eq!(
        api,
        json!({
            "id": id, "num_fmt": null, "b": true, "i": false, "u": false, "h": null,
            "font": "Georgia", "size": 14, "color": "#ff0000", "fill": "#00ff00",
            "strike": true, "v": "middle", "wrap": "clip",
            "borders": {
                "top": { "style": "thin", "color": "#112233" },
                "right": null,
                "bottom": { "style": "double", "color": "#000000" },
                "left": null
            }
        })
    );
}

#[test]
fn each_new_field_alone_gives_a_distinct_id() {
    let fields = [
        json!({ "font": "Arial" }),
        json!({ "size": 11 }),
        json!({ "color": "#010203" }),
        json!({ "fill": "#010203" }),
        json!({ "strike": true }),
        json!({ "v": "top" }),
        json!({ "wrap": "wrap" }),
        json!({ "borders": { "left": { "color": "#000000", "style": "thin" } } }),
    ];
    let mut ids = std::collections::BTreeSet::new();
    for f in fields {
        let c = canonicalise(&styled(f.clone())).unwrap();
        assert_eq!(c.styles.len(), 2, "{f} is not default");
        assert!(ids.insert(c.styles[1].id), "{f} collides");
    }
}

#[test]
fn a_stored_style_with_an_unknown_key_is_read_as_today() {
    // Today's `StoredStyle` has no `deny_unknown_fields`: an unknown key is ignored on read and
    // dropped on re-canonicalise (the plan assumed an error; see the PR notes).
    let c = parse_content(
        r#"{"rows":1000,"cols":26,"cells":[[0,0,"x",5]],
            "styles":[{"id":0},{"id":5,"b":true,"glow":"pink"}]}"#,
    );
    let text = String::from_utf8(canonical_bytes(&canonicalise(&c).unwrap())).unwrap();
    assert!(!text.contains("glow"), "{text}");
    assert!(text.contains(r#"{"b":true,"id":1314100592}"#), "{text}");
}

// ── (c) StylePatch semantics ─────────────────────────────────────────────────

fn patch(v: Value) -> StylePatch {
    serde_json::from_value(v).expect("patch parses")
}

#[test]
fn style_patch_absent_keeps_null_resets_value_sets() {
    assert_eq!(patch(json!({})), StylePatch::default());
    let reset = patch(json!({ "fill": null }));
    assert_eq!(reset.fill, Some(None));
    assert_eq!(reset.color, None);
    let set = patch(json!({
        "font": "Verdana", "size": 12, "color": "#ABCDEF", "fill": "#000000",
        "strike": true, "v": "bottom", "wrap": "overflow"
    }));
    assert_eq!(set.font, Some(Some("Verdana".into())));
    assert_eq!(set.size, Some(Some(12)));
    assert_eq!(set.color, Some(Some("#ABCDEF".into())));
    assert_eq!(set.strike, Some(Some(true)));
    assert_eq!(set.v, Some(Some(VAlign::Bottom)));
    assert_eq!(set.wrap, Some(Some(Wrap::Overflow)));
    // Absent fields stay absent when re-serialised.
    assert_eq!(
        serde_json::to_value(patch(json!({ "fill": null }))).unwrap(),
        json!({ "fill": null })
    );
}

#[test]
fn borders_patch_resets_only_the_named_side() {
    let p = patch(json!({ "borders": { "top": null } }));
    assert_eq!(
        p.borders,
        Some(Some(BordersPatch {
            top: Some(None),
            right: None,
            bottom: None,
            left: None,
        }))
    );
    let p = patch(json!({ "borders": { "left": { "style": "dashed", "color": "#123456" } } }));
    assert_eq!(
        p.borders.unwrap().unwrap().left,
        Some(Some(BorderSide {
            style: BorderStyle::Dashed,
            color: "#123456".into()
        }))
    );
    assert_eq!(patch(json!({ "borders": null })).borders, Some(None));
    assert_eq!(
        serde_json::to_value(patch(json!({ "borders": { "top": null } }))).unwrap(),
        json!({ "borders": { "top": null } })
    );
}

// ── (d) the new ops ──────────────────────────────────────────────────────────

fn parse_ops(list: Value) -> Result<ApplyOpsRequest, egret_sheets::ValidationError> {
    ApplyOpsRequest::parse(json!({ "ops": list }))
}

fn new_op_literals() -> Vec<Value> {
    vec![
        json!({ "op": "borders", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 },
                "preset": "outer", "side": { "style": "thin", "color": "#000000" } }),
        json!({ "op": "merge", "tab": "s2", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 },
                "mode": "horizontal" }),
        json!({ "op": "unmerge", "range": { "r0": 2, "c0": 2, "r1": 2, "c1": 2 } }),
    ]
}

#[test]
fn each_new_op_parses_and_round_trips() {
    for literal in new_op_literals() {
        let req = parse_ops(json!([literal.clone()]))
            .unwrap_or_else(|e| panic!("{literal} does not parse: {e:?}"));
        assert_eq!(serde_json::to_value(&req.ops[0]).unwrap(), literal);
    }
    let ops: Vec<CellOp> = new_op_literals()
        .into_iter()
        .map(|l| serde_json::from_value(l).unwrap())
        .collect();
    assert_eq!(
        ops[0],
        CellOp::Borders {
            tab: None,
            range: range(1, 1, 3, 3),
            preset: BorderPreset::Outer,
            side: Some(BorderSide {
                style: BorderStyle::Thin,
                color: "#000000".into()
            }),
        }
    );
    assert_eq!(
        ops[1],
        CellOp::Merge {
            tab: Some("s2".into()),
            range: range(1, 1, 3, 3),
            mode: MergeMode::Horizontal,
        }
    );
    assert_eq!(
        ops[2],
        CellOp::Unmerge {
            tab: None,
            range: range(2, 2, 2, 2),
        }
    );
    for (tag, preset) in [
        ("all", BorderPreset::All),
        ("inner", BorderPreset::Inner),
        ("horizontal", BorderPreset::Horizontal),
        ("vertical", BorderPreset::Vertical),
        ("top", BorderPreset::Top),
        ("bottom", BorderPreset::Bottom),
        ("left", BorderPreset::Left),
        ("right", BorderPreset::Right),
        ("none", BorderPreset::None),
    ] {
        assert_eq!(
            serde_json::from_value::<BorderPreset>(json!(tag)).unwrap(),
            preset
        );
    }
    for (tag, mode) in [("all", MergeMode::All), ("vertical", MergeMode::Vertical)] {
        assert_eq!(
            serde_json::from_value::<MergeMode>(json!(tag)).unwrap(),
            mode
        );
    }
}

#[test]
fn borders_without_a_side_is_refused_unless_the_preset_is_none() {
    let err = parse_ops(json!([
        { "op": "set", "r": 0, "c": 0, "input": "x" },
        { "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "preset": "outer" }
    ]))
    .unwrap_err();
    assert_eq!(err.field, "ops[1].side", "{err:?}");
    assert!(!err.message.is_empty());
    parse_ops(json!([
        { "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "preset": "none" }
    ]))
    .expect("preset none needs no side");
}

#[test]
fn unknown_preset_mode_and_border_style_are_shape_errors() {
    let err = parse_ops(json!([
        { "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "preset": "diagonal",
          "side": { "style": "thin", "color": "#000000" } }
    ]))
    .unwrap_err();
    assert!(err.field.starts_with("ops[0]"), "{err:?}");
    let err = parse_ops(json!([
        { "op": "merge", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 }, "mode": "diagonal" }
    ]))
    .unwrap_err();
    assert!(err.field.starts_with("ops[0]"), "{err:?}");
    let err = parse_ops(json!([
        { "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "preset": "all",
          "side": { "style": "wavy", "color": "#000000" } }
    ]))
    .unwrap_err();
    assert!(err.field.starts_with("ops[0]"), "{err:?}");
}

#[test]
fn copy_mode_formats_parses() {
    let req = parse_ops(json!([
        { "op": "copy", "src": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 } },
          "dst": { "r0": 5, "c0": 5, "r1": 6, "c1": 6 }, "mode": "formats" }
    ]))
    .unwrap();
    assert!(matches!(
        req.ops[0],
        CellOp::Copy {
            mode: CopyMode::Formats,
            ..
        }
    ));
}

#[test]
fn out_of_range_style_values_reach_validation_not_serde() {
    // Validation sentences are T2's; serde must accept the raw values.
    for style in [
        json!({ "size": 0 }),
        json!({ "size": 73 }),
        json!({ "color": "red" }),
        json!({ "color": "#ABCDEF" }),
        json!({ "fill": "#ABCDEF" }),
        json!({ "font": "Comic Sans MS" }),
    ] {
        parse_ops(json!([
            { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "style": style }
        ]))
        .unwrap_or_else(|e| panic!("{style} must reach validation: {e:?}"));
    }
}

// ── (e) OpenAPI ──────────────────────────────────────────────────────────────

fn doc() -> Value {
    serde_json::to_value(openapi()).unwrap()
}

fn schema<'a>(doc: &'a Value, name: &str) -> &'a Value {
    let s = &doc["components"]["schemas"][name];
    assert!(s.is_object(), "schema {name} missing");
    s
}

fn strings(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn props(s: &Value) -> Vec<String> {
    let mut out: Vec<String> = s["properties"]
        .as_object()
        .map(|p| p.keys().cloned().collect())
        .unwrap_or_default();
    out.sort();
    out
}

#[test]
fn openapi_carries_the_g7a_schemas() {
    let doc = doc();
    for name in [
        "VAlign",
        "Wrap",
        "BorderStyle",
        "BorderSide",
        "Borders",
        "BordersPatch",
        "BorderPreset",
        "MergeMode",
        "TabMerges",
    ] {
        schema(&doc, name);
    }
    assert_eq!(
        strings(&schema(&doc, "VAlign")["enum"]),
        ["bottom", "middle", "top"]
    );
    assert_eq!(
        strings(&schema(&doc, "Wrap")["enum"]),
        ["clip", "overflow", "wrap"]
    );
    assert_eq!(
        strings(&schema(&doc, "BorderStyle")["enum"]),
        ["dashed", "dotted", "double", "medium", "thick", "thin"]
    );
    assert_eq!(
        strings(&schema(&doc, "BorderPreset")["enum"]),
        [
            "all",
            "bottom",
            "horizontal",
            "inner",
            "left",
            "none",
            "outer",
            "right",
            "top",
            "vertical"
        ]
    );
    assert_eq!(
        strings(&schema(&doc, "MergeMode")["enum"]),
        ["all", "horizontal", "vertical"]
    );
    assert_eq!(
        strings(&schema(&doc, "CopyMode")["enum"]),
        ["all", "formats", "formulas", "values"]
    );
    assert_eq!(props(schema(&doc, "BorderSide")), ["color", "style"]);
    assert_eq!(
        props(schema(&doc, "Borders")),
        ["bottom", "left", "right", "top"]
    );
    assert_eq!(props(schema(&doc, "TabMerges")), ["ranges", "tab"]);

    let style = schema(&doc, "CellStyle");
    for f in [
        "font", "size", "color", "fill", "strike", "v", "wrap", "borders",
    ] {
        assert!(props(style).contains(&f.to_string()), "CellStyle.{f}");
        assert!(
            !strings(&style["required"]).contains(&f.to_string()),
            "CellStyle.{f} is optional"
        );
    }
    let patch = schema(&doc, "StylePatch");
    for f in [
        "font", "size", "color", "fill", "strike", "v", "wrap", "borders",
    ] {
        assert!(props(patch).contains(&f.to_string()), "StylePatch.{f}");
    }

    let snap = schema(&doc, "SheetSnapshot");
    assert!(
        strings(&snap["required"]).contains(&"merges".to_string()),
        "{snap}"
    );
    let resp = schema(&doc, "ApplyOpsResponse");
    assert!(props(resp).contains(&"merges".to_string()));
    assert!(!strings(&resp["required"]).contains(&"merges".to_string()));

    let op = schema(&doc, "CellOp");
    let tags: Vec<String> = op["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            v["properties"]["op"]["enum"][0]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    for t in ["borders", "merge", "unmerge"] {
        assert!(tags.contains(&t.to_string()), "CellOp {t}: {tags:?}");
    }
}

#[test]
fn snapshot_and_response_serialise_merges_as_the_contract_says() {
    let snap: SheetSnapshot = serde_json::from_value(json!({
        "rows": 1000, "cols": 26, "cells": [], "styles": [], "col_widths": {}, "row_heights": {},
        "frozen": { "rows": 0, "columns": 0 }, "truncated": false
    }))
    .unwrap();
    assert!(snap.merges.is_empty());
    assert_eq!(serde_json::to_value(&snap).unwrap()["merges"], json!([]));

    let resp: ApplyOpsResponse = serde_json::from_value(json!({
        "rev": 2, "version": 1, "changed": [], "styles": [], "inverse": [], "rows": 1000,
        "cols": 26, "reload": false
    }))
    .unwrap();
    assert!(serde_json::to_value(&resp).unwrap().get("merges").is_none());
    let mut resp = resp;
    resp.merges = vec![TabMerges {
        tab: "s1".into(),
        ranges: vec![range(1, 1, 3, 3)],
    }];
    assert_eq!(
        serde_json::to_value(&resp).unwrap()["merges"],
        json!([{ "tab": "s1", "ranges": [{ "r0": 1, "c0": 1, "r1": 3, "c1": 3 }] }])
    );
}

// ── (f) stored merges ────────────────────────────────────────────────────────

#[test]
fn content_without_merges_has_no_merges_key() {
    let text = String::from_utf8(canonical_bytes(&SheetContent::default())).unwrap();
    assert!(!text.contains("merges"), "{text}");
    let c = parse_content(S3_CONTENT);
    assert!(c.merges.is_empty());
}

#[test]
fn stored_merges_sit_between_frozen_and_row_heights() {
    let c = SheetContent {
        merges: vec![[1, 1, 3, 3]],
        ..SheetContent::default()
    };
    let text = String::from_utf8(canonical_bytes(&c)).unwrap();
    assert!(
        text.contains(r#""frozen":{"columns":0,"rows":0},"merges":[[1,1,3,3]],"row_heights":{}"#),
        "{text}"
    );
    let back: SheetContent = serde_json::from_str(&text).unwrap();
    assert_eq!(back.merges, vec![[1, 1, 3, 3]]);
}

// ── call site: POST …/cells and open ─────────────────────────────────────────

fn not_implemented(body: &Value, index: u64) {
    assert_eq!(body["code"], "invalid_op", "{body}");
    assert_eq!(body["details"]["index"], index, "{body}");
    assert!(
        body["details"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("not implemented yet"),
        "{body}"
    );
}

#[tokio::test]
async fn new_ops_answer_not_implemented_and_write_nothing() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let cases = vec![
        json!({ "op": "borders", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 },
                "preset": "outer", "side": { "style": "thin", "color": "#000000" } }),
        json!({ "op": "merge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 }, "mode": "all" }),
        json!({ "op": "unmerge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 } }),
        json!({ "op": "copy", "src": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 } },
                "dst": { "r0": 4, "c0": 4, "r1": 4, "c1": 4 }, "mode": "formats" }),
        json!({ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 },
                "style": { "size": 0 } }),
        json!({ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 },
                "style": { "b": true, "borders": { "top": null } } }),
    ];
    for op in cases {
        let (s, _, b) = ops(
            &f,
            id,
            "s1",
            &etag,
            json!([{ "op": "set", "r": 0, "c": 0, "input": "kept?" }, op]),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{op}: {b}");
        not_implemented(&b, 1);
    }
    let (_, etag_after) = get(&f, id).await;
    assert_eq!(etag_after, etag, "nothing was written");
}

#[tokio::test]
async fn each_new_style_field_alone_is_refused_by_name_at_the_route() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let cases = [
        ("font", json!({ "font": "Arial" })),
        ("size", json!({ "size": 12 })),
        ("color", json!({ "color": "#FF0000" })),
        ("fill", json!({ "fill": "#FFFF00" })),
        ("strike", json!({ "strike": true })),
        ("v", json!({ "v": "middle" })),
        ("wrap", json!({ "wrap": "wrap" })),
        ("borders", json!({ "borders": { "top": null } })),
    ];
    for (field, style) in cases {
        let (s, _, b) = ops(
            &f,
            id,
            "s1",
            &etag,
            json!([{ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "style": style }]),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{field}: {b}");
        not_implemented(&b, 0);
        let reason = b["details"]["reason"].as_str().unwrap_or_default();
        assert!(reason.contains(&format!("`{field}`")), "{field}: {b}");
    }
    let (_, etag_after) = get(&f, id).await;
    assert_eq!(etag_after, etag, "nothing was written");
}

#[tokio::test]
async fn borders_without_side_is_invalid_input_at_the_route() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 }, "preset": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_input", "{b}");
    assert!(b.to_string().contains("ops[0].side"), "{b}");
}

#[tokio::test]
async fn existing_format_still_applies_and_open_carries_empty_merges_for_a_viewer() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, h, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([
            { "op": "set", "r": 0, "c": 0, "input": "Region" },
            { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 },
              "style": { "b": true, "num_fmt": null } }
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b.get("merges").is_none(), "no merge changed: {b}");
    let _ = etag_of(&h);
    for tok in [&f.owner_tok, &f.viewer_tok] {
        let (s, snap) = open(&f, tok, id, "s1").await;
        assert_eq!(s, StatusCode::OK, "{snap}");
        let snapshot = &snap["sheet"];
        assert_eq!(snapshot["merges"], json!([]), "{snapshot}");
        let style = snapshot["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["b"] == true)
            .expect("bold style");
        assert!(style.get("strike").is_none(), "{style}");
        assert!(style.get("borders").is_none(), "{style}");
    }
}
