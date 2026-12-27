//! G2 T2 — validation of schema-2 documents (plan 2026-12-24-r5-sheets-g2-doc-v3-plan.md T2).
//! Pure: every document is hand-written JSON through `doc::parse`.

use egret_sheets::doc;
use egret_sheets::sheet::objects::{first_overlap, footprint, fresh_key};
use egret_sheets::{CellRange, SheetObject};
use serde_json::{json, Value};

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn params() -> Value {
    json!({ "version": 2,
            "spec": { "metrics": ["sum:revenue"], "dimensions": ["region"], "columns": [],
                      "filters": [], "orderby": [], "row_limit": 10000,
                      "rollup_groups": [["region"], []], "temporal_units": {} },
            "settings": { "pivot.rows": ["region"], "pivot.cols": [],
                          "pivot.metrics": ["sum:revenue"] } })
}

fn table(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
}

fn pivot(id: &str, r: u32, c: u32, source: Value) -> Value {
    json!({ "type": "pivot", "id": id, "name": "Pivot", "anchor": { "r": r, "c": c },
            "viz": { "source": source, "viz_type": "pivot_table", "params": params(),
                     "filters": [] } })
}

fn chart(id: &str, r: u32, c: u32, source: Value) -> Value {
    json!({ "type": "chart", "id": id, "name": "Chart", "anchor": { "r": r, "c": c },
            "px": { "w": 640, "h": 360 },
            "viz": { "source": source, "viz_type": "bar", "params": params(), "filters": [] } })
}

fn sheet(key: &str, name: &str, objects: Vec<Value>) -> Value {
    json!({ "key": key, "name": name, "kind": "sheet", "objects": objects })
}

fn wb(tabs: Vec<Value>) -> Value {
    json!({ "schema": 2, "active_tab": tabs[0]["key"], "tabs": tabs })
}

#[track_caller]
fn refused(tabs: Vec<Value>, field: &str) -> String {
    let err = doc::parse(wb(tabs)).expect_err("refused");
    assert_eq!(err.field, field, "{err:?}");
    err.message
}

#[track_caller]
fn accepted(tabs: Vec<Value>) {
    doc::parse(wb(tabs)).expect("a valid schema-2 document");
}

// ── accepted documents ──────────────────────────────────────────────────────

#[test]
fn a_table_at_a1_and_a_chart_at_h2_pass() {
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![
            table("o1", "Orders", 0, 0, 15, 6),
            chart("o2", 1, 7, json!({ "tab": "o1" })),
        ],
    )]);
}

#[test]
fn a_table_may_share_the_name_of_its_own_host_sheet_only() {
    accepted(vec![sheet(
        "s1",
        "Orders",
        vec![table("o1", "Orders", 0, 0, 15, 6)],
    )]);
    let msg = refused(
        vec![
            sheet("s1", "Orders", vec![]),
            sheet("s2", "Other", vec![table("o1", "orders", 0, 0, 15, 6)]),
        ],
        "tabs[1].objects[0].name",
    );
    assert!(msg.contains("Orders"), "{msg}");
}

#[test]
fn two_tables_with_one_name_are_refused() {
    refused(
        vec![
            sheet("s1", "A", vec![table("o1", "Orders", 0, 0, 15, 6)]),
            sheet("s2", "B", vec![table("o2", "ORDERS", 0, 0, 15, 6)]),
        ],
        "tabs[1].objects[0].name",
    );
}

#[test]
fn adjacent_footprints_are_not_overlapping() {
    // Table A1:F17 and a pivot 1×1 right below it at A18.
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![
            table("o1", "Orders", 0, 0, 15, 6),
            pivot("o2", 17, 0, json!({ "tab": "o1" })),
        ],
    )]);
    // Two tables side by side: the second starts in the column after the first ends.
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![
            table("o1", "Orders", 0, 0, 15, 6),
            table("o2", "Items", 0, 6, 15, 6),
        ],
    )]);
}

#[test]
fn a_fill_sheet_table_may_share_its_sheet_with_a_chart_but_not_a_pivot() {
    let mut fill = table("o1", "Orders", 0, 0, 15, 6);
    fill["fill_sheet"] = json!(true);
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![fill.clone(), chart("o2", 1, 7, json!({ "tab": "o1" }))],
    )]);
    refused(
        vec![sheet(
            "s1",
            "Sheet1",
            vec![fill, pivot("o2", 30, 0, json!({ "tab": "o1" }))],
        )],
        "tabs[0].objects[1].anchor",
    );
}

// ── refused documents ───────────────────────────────────────────────────────

#[test]
fn a_schema_2_doc_has_only_sheet_tabs() {
    let data = json!({ "key": "t1", "name": "Sales", "kind": "data",
                       "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } });
    refused(vec![data], "tabs[0].kind");
    let chart_tab = json!({ "key": "t1", "name": "C", "kind": "chart" });
    refused(vec![chart_tab], "tabs[0].kind");
}

#[test]
fn a_sheet_tab_of_a_schema_2_doc_has_no_source_calculated_or_viz() {
    let mut t = sheet("s1", "Sheet1", vec![]);
    t["source"] = json!({ "type": "sql", "database_id": DB, "sql": "SELECT 1" });
    refused(vec![t], "tabs[0].source");
    let mut t = sheet("s1", "Sheet1", vec![]);
    t["calculated"] = json!([{ "id": "c_a", "name": "A", "formula": "=1" }]);
    refused(vec![t], "tabs[0].calculated");
    let mut t = sheet("s1", "Sheet1", vec![]);
    t["viz"] = json!({ "source": { "tab": "o1" }, "viz_type": "bar", "params": params() });
    refused(vec![t], "tabs[0].viz");
}

#[test]
fn objects_need_schema_2() {
    let mut d = wb(vec![sheet(
        "s1",
        "Sheet1",
        vec![table("o1", "Orders", 0, 0, 15, 6)],
    )]);
    d["schema"] = json!(1);
    let err = doc::parse(d).expect_err("schema 1 has no objects");
    assert_eq!(err.field, "tabs[0].objects", "{err:?}");
}

#[test]
fn schema_3_is_still_refused() {
    let mut d = wb(vec![sheet("s1", "Sheet1", vec![])]);
    d["schema"] = json!(3);
    assert_eq!(doc::parse(d).expect_err("refused").field, "schema");
}

#[test]
fn ids_are_unique_across_tabs_and_objects() {
    let msg = refused(
        vec![sheet(
            "s1",
            "Sheet1",
            vec![table("s1", "Orders", 0, 0, 15, 6)],
        )],
        "tabs[0].objects[0].id",
    );
    assert!(msg.contains("s1"), "{msg}");
    refused(
        vec![
            sheet("s1", "A", vec![table("o1", "Orders", 0, 0, 15, 6)]),
            sheet("s2", "B", vec![chart("o1", 0, 0, json!({ "tab": "o1" }))]),
        ],
        "tabs[1].objects[0].id",
    );
}

#[test]
fn an_object_id_follows_the_tab_key_pattern() {
    refused(
        vec![sheet(
            "s1",
            "Sheet1",
            vec![table("O-1", "Orders", 0, 0, 15, 6)],
        )],
        "tabs[0].objects[0].id",
    );
}

#[test]
fn table_sizes_are_1_to_500() {
    for (rows, cols, field) in [
        (0, 6, "tabs[0].objects[0].size.rows"),
        (501, 6, "tabs[0].objects[0].size.rows"),
        (15, 0, "tabs[0].objects[0].size.cols"),
        (15, 501, "tabs[0].objects[0].size.cols"),
    ] {
        refused(
            vec![sheet(
                "s1",
                "Sheet1",
                vec![table("o1", "Orders", 0, 0, rows, cols)],
            )],
            field,
        );
    }
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![table("o1", "Orders", 0, 0, 500, 500)],
    )]);
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![table("o1", "Orders", 0, 0, 1, 1)],
    )]);
}

#[test]
fn chart_pixels_are_in_range() {
    for (w, h, field) in [
        (119, 360, "tabs[0].objects[1].px.w"),
        (4001, 360, "tabs[0].objects[1].px.w"),
        (640, 79, "tabs[0].objects[1].px.h"),
        (640, 4001, "tabs[0].objects[1].px.h"),
    ] {
        let mut c = chart("o2", 1, 7, json!({ "tab": "o1" }));
        c["px"] = json!({ "w": w, "h": h });
        refused(
            vec![sheet(
                "s1",
                "Sheet1",
                vec![table("o1", "Orders", 0, 0, 15, 6), c],
            )],
            field,
        );
    }
    let mut c = chart("o2", 1, 7, json!({ "tab": "o1" }));
    c["px"] = json!({ "w": 120, "h": 80 });
    accepted(vec![sheet(
        "s1",
        "Sheet1",
        vec![table("o1", "Orders", 0, 0, 15, 6), c],
    )]);
}

#[test]
fn at_most_50_objects_per_sheet_and_200_per_document() {
    let charts = |n: usize, from: usize| -> Vec<Value> {
        (from..from + n)
            .map(|i| chart(&format!("c{i}"), 0, 0, json!({ "tab": "o1" })))
            .collect()
    };
    let with_table = |mut v: Vec<Value>| {
        v.insert(0, table("o1", "Orders", 0, 0, 15, 6));
        v
    };
    // 1 table + 49 charts = 50: ok. One more: refused at the sheet's `objects`.
    accepted(vec![sheet("s1", "A", with_table(charts(49, 0)))]);
    let msg = refused(
        vec![sheet("s1", "A", with_table(charts(50, 0)))],
        "tabs[0].objects",
    );
    assert!(msg.contains("50"), "{msg}");
    // 4 sheets × 50 = 200 ok (the first holds the table); the 201st is refused at `tabs`.
    let mut tabs = vec![sheet("s1", "A", with_table(charts(49, 0)))];
    for (k, name) in [("s2", "B"), ("s3", "C"), ("s4", "D")] {
        let from = 100 + tabs.len() * 50;
        tabs.push(sheet(k, name, charts(50, from)));
    }
    accepted(tabs.clone());
    tabs.push(sheet("s5", "E", charts(1, 900)));
    let msg = refused(tabs, "tabs");
    assert!(msg.contains("200"), "{msg}");
}

#[test]
fn a_table_past_the_last_row_or_column_is_refused() {
    // 15 rows from row 99,990 needs rows up to 100,006; the sheet ends at 99,999.
    refused(
        vec![sheet(
            "s1",
            "A",
            vec![table("o1", "Orders", 99_990, 0, 15, 6)],
        )],
        "tabs[0].objects[0].anchor",
    );
    refused(
        vec![sheet("s1", "A", vec![table("o1", "Orders", 0, 700, 15, 6)])],
        "tabs[0].objects[0].anchor",
    );
    // Exactly to the last row and column fits (rows 99,983..=99,999 = anchor + 15 + 2).
    accepted(vec![sheet(
        "s1",
        "A",
        vec![table("o1", "Orders", 99_983, 696, 15, 6)],
    )]);
}

#[test]
fn overlapping_footprints_are_refused_and_name_the_other_object() {
    let msg = refused(
        vec![sheet(
            "s1",
            "A",
            vec![
                table("o1", "Orders", 0, 0, 15, 6),
                table("o2", "Items", 10, 3, 5, 2),
            ],
        )],
        "tabs[0].objects[1].anchor",
    );
    assert!(msg.contains("Orders"), "{msg}");
    // A pivot (1×1) on the table's last cell also overlaps.
    refused(
        vec![sheet(
            "s1",
            "A",
            vec![
                table("o1", "Orders", 0, 0, 15, 6),
                pivot("o2", 16, 5, json!({ "tab": "o1" })),
            ],
        )],
        "tabs[0].objects[1].anchor",
    );
}

#[test]
fn a_chart_never_overlaps_anything() {
    accepted(vec![sheet(
        "s1",
        "A",
        vec![
            table("o1", "Orders", 0, 0, 15, 6),
            chart("o2", 2, 2, json!({ "tab": "o1" })),
            chart("o3", 2, 2, json!({ "tab": "o1" })),
        ],
    )]);
}

#[test]
fn a_pivot_reads_a_table_object() {
    let src = |k: &str| json!({ "tab": k });
    accepted(vec![sheet(
        "s1",
        "A",
        vec![
            table("o1", "Orders", 0, 0, 15, 6),
            pivot("o2", 20, 0, src("o1")),
        ],
    )]);
    // A pivot whose viz source names a chart.
    let msg = refused(
        vec![sheet(
            "s1",
            "A",
            vec![
                table("o1", "Orders", 0, 0, 15, 6),
                chart("o3", 1, 7, src("o1")),
                pivot("o2", 20, 0, src("o3")),
            ],
        )],
        "tabs[0].objects[2].viz.source",
    );
    assert!(msg.contains("o3"), "{msg}");
    // A source that names nothing.
    refused(
        vec![sheet(
            "s1",
            "A",
            vec![
                table("o1", "Orders", 0, 0, 15, 6),
                pivot("o2", 20, 0, src("zz")),
            ],
        )],
        "tabs",
    );
}

#[test]
fn a_chart_reads_a_table_a_pivot_or_a_sheet_range() {
    let range =
        json!({ "range": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 5, "c1": 2 } } });
    accepted(vec![sheet(
        "s1",
        "A",
        vec![
            table("o1", "Orders", 0, 0, 15, 6),
            pivot("o2", 20, 0, json!({ "tab": "o1" })),
            chart("o3", 1, 7, json!({ "pivot": "o2" })),
            chart("o4", 2, 7, range),
        ],
    )]);
    // `pivot` naming a table object is the wrong kind.
    refused(
        vec![sheet(
            "s1",
            "A",
            vec![
                table("o1", "Orders", 0, 0, 15, 6),
                chart("o3", 1, 7, json!({ "pivot": "o1" })),
            ],
        )],
        "tabs[0].objects[1].viz.source",
    );
}

#[test]
fn a_table_checks_its_calculated_columns_like_a_data_tab() {
    let mut t = table("o1", "Orders", 0, 0, 15, 6);
    t["calculated"] = json!([{ "id": "bad", "name": "A", "formula": "=1" }]);
    refused(
        vec![sheet("s1", "A", vec![t])],
        "tabs[0].objects[0].calculated[0].id",
    );
    let mut t = table("o1", "Orders", 0, 0, 15, 6);
    t["calculated"] = json!([{ "id": "c_a", "name": "A", "formula": "1+1" }]);
    refused(
        vec![sheet("s1", "A", vec![t])],
        "tabs[0].objects[0].calculated[0].formula",
    );
    let mut t = table("o1", "Orders", 0, 0, 15, 6);
    t["calculated"] = (0..51)
        .map(|i| json!({ "id": format!("c_{i}"), "name": format!("N{i}"), "formula": "=1" }))
        .collect::<Vec<_>>()
        .into();
    refused(
        vec![sheet("s1", "A", vec![t])],
        "tabs[0].objects[0].calculated",
    );
}

#[test]
fn check_calc_columns_reads_table_objects_and_previous_ones() {
    let calc = |formulas: &[&str]| -> Value {
        formulas
            .iter()
            .enumerate()
            .map(|(i, f)| json!({ "id": format!("c_{i}"), "name": format!("N{i}"), "formula": f }))
            .collect::<Vec<_>>()
            .into()
    };
    let doc_with = |formulas: &[&str]| {
        let mut t = table("o1", "Orders", 0, 0, 15, 6);
        t["calculated"] = calc(formulas);
        doc::parse(wb(vec![sheet("s1", "A", vec![t])])).unwrap()
    };
    let prev = doc_with(&["=1", "=2", "=3"]);
    // Over the lowered limit 1: kept as is passes, adding one is refused, a new doc is refused.
    assert!(doc::check_calc_columns(&prev, Some(&prev), 1).is_ok());
    let err = doc::check_calc_columns(&doc_with(&["=1", "=2", "=4"]), Some(&prev), 1)
        .expect_err("a rewritten formula over the limit");
    assert_eq!(err.field, "tabs[0].objects[0].calculated");
    assert!(doc::check_calc_columns(&prev, None, 1).is_err());
}

#[test]
fn a_bad_filter_op_or_viz_key_in_an_object_names_its_path() {
    let mut t = table("o1", "Orders", 0, 0, 15, 6);
    t["filters"] = json!([{ "column": "a", "op": "nope", "values": [] }]);
    refused(
        vec![sheet("s1", "A", vec![t])],
        "tabs[0].objects[0].filters[0].op",
    );
    let mut c = chart("o2", 1, 7, json!({ "tab": "o1" }));
    c["viz"]["extra"] = json!(1);
    refused(
        vec![sheet(
            "s1",
            "A",
            vec![table("o1", "Orders", 0, 0, 15, 6), c],
        )],
        "tabs[0].objects[1].viz.extra",
    );
}

#[test]
fn a_bad_object_literal_names_the_failing_field() {
    let mut t = table("o1", "Orders", 0, 0, 15, 6);
    t["size"] = json!({ "rows": 15 });
    let msg = refused(vec![sheet("s1", "A", vec![t])], "tabs[0].objects[0].size");
    assert!(msg.contains("cols"), "{msg}");
    let t = json!({ "type": "gadget", "id": "o1" });
    refused(vec![sheet("s1", "A", vec![t])], "tabs[0].objects[0].type");
}

// ── footprint, overlap and fresh keys ───────────────────────────────────────

fn obj(v: Value) -> SheetObject {
    serde_json::from_value(v).unwrap()
}

const LIMITS: (u32, u32) = (100_000, 702);

fn rect(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

#[test]
fn footprints_follow_the_plan() {
    // A1, 15 rows × 6 columns: caption + header + 15 rows = A1:F17.
    assert_eq!(
        footprint(&obj(table("o1", "Orders", 0, 0, 15, 6)), LIMITS),
        Some(rect(0, 0, 16, 5))
    );
    assert_eq!(
        footprint(&obj(table("o1", "Orders", 4, 2, 1, 1)), LIMITS),
        Some(rect(4, 2, 6, 2))
    );
    let mut fill = table("o1", "Orders", 4, 2, 1, 1);
    fill["fill_sheet"] = json!(true);
    assert_eq!(footprint(&obj(fill), LIMITS), Some(rect(0, 0, 99_999, 701)));
    assert_eq!(
        footprint(&obj(pivot("o2", 3, 4, json!({ "tab": "o1" }))), LIMITS),
        Some(rect(3, 4, 3, 4))
    );
    assert_eq!(
        footprint(&obj(chart("o3", 3, 4, json!({ "tab": "o1" }))), LIMITS),
        None
    );
    // An extent a client sends is not the pivot's size (G4): that differs per viewer.
    let mut p = pivot("o2", 3, 4, json!({ "tab": "o1" }));
    p["extent"] = json!({ "rows": 5, "cols": 3 });
    assert_eq!(footprint(&obj(p), LIMITS), Some(rect(3, 4, 3, 4)));
}

#[test]
fn first_overlap_skips_the_candidate_itself_and_charts() {
    let objs = vec![
        obj(table("o1", "Orders", 0, 0, 15, 6)),
        obj(chart("o2", 1, 1, json!({ "tab": "o1" }))),
        obj(pivot("o3", 30, 0, json!({ "tab": "o1" }))),
    ];
    let hit = first_overlap(&objs, &rect(5, 5, 6, 6), None).expect("the table");
    assert!(matches!(hit, SheetObject::Table { .. }));
    assert!(first_overlap(&objs, &rect(5, 5, 6, 6), Some("o1")).is_none());
    // Touching without sharing a cell: row 17 / column 6 are free.
    assert!(first_overlap(&objs, &rect(17, 0, 20, 5), None).is_none());
    assert!(first_overlap(&objs, &rect(0, 6, 3, 8), None).is_none());
    // The chart's anchor cell never blocks.
    assert!(first_overlap(&objs, &rect(40, 40, 41, 41), None).is_none());
    assert!(first_overlap(&objs, &rect(30, 0, 30, 0), None).is_some());
}

#[test]
fn fresh_key_is_the_first_free_sn() {
    let taken = |keys: &[&str]| -> Vec<String> { keys.iter().map(|s| s.to_string()).collect() };
    assert_eq!(fresh_key(&taken(&[])), "s1");
    assert_eq!(fresh_key(&taken(&["s1", "s2", "x"])), "s3");
    assert_eq!(fresh_key(&taken(&["s2"])), "s1");
}
