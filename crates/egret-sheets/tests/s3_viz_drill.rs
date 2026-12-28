//! S3 B6: drill-through from a pivot cell to its rows (spec §4.5, S3-10, §6.5, §7.3).
//!
//! Part 1 tests `viz::drill::drill_tab` (pure). Part 2 runs `POST …/viz/drill` against
//! `egret_test` with a real `CedarPdp` and a fake engine that records every statement.

use std::collections::{BTreeMap, HashMap};

use chrono_tz::Tz;
use egret_query_api::Param;
use egret_sheets::dto::{
    CalcColumn, ColumnMeta, ColumnType, FilterOp, FilterSpec, SheetTab, TabKind, WorkbookDoc,
};
use egret_sheets::filters;
use egret_sheets::viz::drill::{drill_tab, DrillError};
use egret_sheets::viz::VizError;
use serde_json::{json, Value};

// ── part 1: drill_tab ───────────────────────────────────────────────────────

fn col(id: &str, title: &str, ty: ColumnType) -> ColumnMeta {
    ColumnMeta {
        id: id.into(),
        title: title.into(),
        ty,
        key: false,
        masked: Some(false),
        calc: false,
        formula: None,
        error: None,
    }
}

fn cols() -> Vec<ColumnMeta> {
    vec![
        col("region", "Region", ColumnType::S),
        col("status", "Status", ColumnType::S),
        col("revenue", "Revenue", ColumnType::N),
        col("order_date", "Order date", ColumnType::D),
        col("order_ts", "Order ts", ColumnType::Ts),
        col("paid", "Paid", ColumnType::B),
        ColumnMeta {
            calc: true,
            formula: Some("=revenue*0.9".into()),
            ..col("c_net", "Net", ColumnType::N)
        },
    ]
}

fn data_tab() -> Value {
    json!({
        "key": "t1", "name": "Sales", "kind": "data",
        "source": { "type": "table", "database_id": "00000000-0000-0000-0000-000000000001",
                    "catalog": "iceberg", "schema": "sales", "table": "orders" },
        "calculated": [{ "id": "c_net", "name": "Net", "formula": "=revenue*0.9" }],
        "columns": [{ "id": "region", "label": "Area", "hidden": false, "width": 120,
                      "format": { "kind": "general" } }],
        "order": ["region", "status"],
        "frozen": { "columns": 1 },
        "sort": [{ "column": "revenue", "dir": "desc" }],
        "filters": [{ "column": "status", "op": "eq", "values": ["void"] }]
    })
}

/// A pivot over `t1`: rows `dims`, `units` per date field, its own filter `status = paid`.
fn pivot(dims: &[&str], units: Value) -> Value {
    json!({
        "key": "p1", "name": "Revenue by region", "kind": "pivot",
        "viz": {
            "source": { "tab": "t1" },
            "viz_type": "pivot_table",
            "params": {
                "version": 2,
                "spec": {
                    "metrics": ["count:*", "sum:revenue"],
                    "dimensions": dims,
                    "rollup_groups": dims.iter().map(|d| vec![*d]).collect::<Vec<_>>(),
                    "temporal_units": units,
                    "filters": [], "row_limit": 10000
                },
                "settings": {}
            },
            "filters": [{ "column": "status", "op": "eq", "values": ["paid"] }]
        }
    })
}

fn doc_with(tabs: Vec<Value>) -> WorkbookDoc {
    serde_json::from_value(json!({ "schema": 1, "active_tab": "t1", "tabs": tabs })).unwrap()
}

fn std_doc() -> WorkbookDoc {
    doc_with(vec![
        data_tab(),
        pivot(&["region", "order_date"], json!({ "order_date": "month" })),
    ])
}

fn cell(v: Value) -> BTreeMap<String, Value> {
    serde_json::from_value(v).unwrap()
}

fn utc() -> Tz {
    chrono_tz::UTC
}

fn drill(doc: &WorkbookDoc, c: Value) -> Result<SheetTab, DrillError> {
    drill_tab(doc, "p1", &cell(c), &cols(), utc())
}

fn f(column: &str, op: FilterOp, values: &[&str]) -> FilterSpec {
    FilterSpec {
        column: column.into(),
        op,
        values: if op == FilterOp::IsNull {
            None
        } else {
            Some(values.iter().map(|s| s.to_string()).collect())
        },
    }
}

fn paid() -> FilterSpec {
    f("status", FilterOp::Eq, &["paid"])
}

fn date_bounds(field: &str, ge: &str, lt: &str) -> Vec<FilterSpec> {
    vec![f(field, FilterOp::Ge, &[ge]), f(field, FilterOp::Lt, &[lt])]
}

#[test]
fn returns_a_data_tab_with_the_source_and_calculated_copied_and_one_filter_per_key() {
    let doc = std_doc();
    let tab = drill(
        &doc,
        json!({ "region": "North", "order_date": "2026-03-01" }),
    )
    .unwrap();
    let src = &doc.tabs[0];
    assert_eq!(tab.kind, TabKind::Data);
    assert_eq!(tab.source, src.source);
    assert_eq!(
        tab.calculated,
        vec![CalcColumn {
            id: "c_net".into(),
            name: "Net".into(),
            formula: "=revenue*0.9".into()
        }]
    );
    // Display settings follow the source; its own filters do not (S3-6).
    assert_eq!(tab.columns, src.columns);
    assert_eq!(tab.order, src.order);
    assert_eq!(tab.frozen, src.frozen);
    assert_eq!(tab.sort, src.sort);
    let mut want = vec![paid(), f("region", FilterOp::Eq, &["North"])];
    want.extend(date_bounds("order_date", "2026-03-01", "2026-04-01"));
    assert_eq!(tab.filters, want);
    assert_eq!(tab.viz, None);
    assert_eq!(tab.content, None);
    assert_eq!(tab.name, "Sales – North, Mar 2026");
    // A fresh, valid key.
    assert!(!doc.tabs.iter().any(|t| t.key == tab.key), "{}", tab.key);
    assert!(
        (1..=16).contains(&tab.key.len())
            && tab
                .key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "{}",
        tab.key
    );
}

#[test]
fn drill_on_null_key_uses_is_null() {
    let tab = drill(
        &std_doc(),
        json!({ "region": null, "order_date": "2026-03-01" }),
    )
    .unwrap();
    assert_eq!(tab.filters[1], f("region", FilterOp::IsNull, &[]));
    assert_eq!(tab.filters[1].values, None);
    assert_eq!(tab.name, "Sales – (blank), Mar 2026");
    // A NULL date bucket is the blank bucket too, never a date range.
    let tab = drill(&std_doc(), json!({ "region": "N", "order_date": null })).unwrap();
    assert_eq!(
        tab.filters,
        vec![
            paid(),
            f("region", FilterOp::Eq, &["N"]),
            f("order_date", FilterOp::IsNull, &[])
        ]
    );
}

/// The pivot projects a calculated dimension's error as NULL, so its `(blank)` group holds the
/// error rows. `is_null` on a calculated column leaves errors out, so the drill asks for
/// `is_blank` there (and keeps `is_null` for a source column).
#[test]
fn a_blank_calculated_key_drills_with_is_blank_and_a_source_key_with_is_null() {
    let doc = doc_with(vec![data_tab(), pivot(&["region", "c_net"], json!({}))]);
    let tab = drill(&doc, json!({ "region": null, "c_net": null })).unwrap();
    let blank = |column: &str, op| FilterSpec {
        column: column.into(),
        op,
        values: None,
    };
    assert_eq!(
        tab.filters[1..],
        [
            blank("region", FilterOp::IsNull),
            blank("c_net", FilterOp::IsBlank),
        ]
    );
}

#[test]
fn month_bucket_is_ge_start_and_lt_next_start_and_december_rolls_the_year() {
    let doc = std_doc();
    let tab = drill(&doc, json!({ "order_date": "2026-03-01" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-03-01", "2026-04-01")[..]
    );
    let tab = drill(&doc, json!({ "order_date": "2026-12-01" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-12-01", "2027-01-01")[..]
    );
    assert_eq!(tab.name, "Sales – Dec 2026");
}

#[test]
fn iso_week_starts_monday_across_a_year_boundary() {
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["order_date"], json!({ "order_date": "week" })),
    ]);
    let tab = drill(&doc, json!({ "order_date": "2026-12-28" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-12-28", "2027-01-04")[..]
    );
    assert_eq!(tab.name, "Sales – Week of 2026-12-28");
    // A value inside the week (Friday 2027-01-01) still drills the Monday-start week.
    let tab = drill(&doc, json!({ "order_date": "2027-01-01" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-12-28", "2027-01-04")[..]
    );
    // A Sunday belongs to the week that started the Monday before.
    let tab = drill(&doc, json!({ "order_date": "2027-01-03" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-12-28", "2027-01-04")[..]
    );
}

#[test]
fn quarter_q4_runs_october_first_to_january_first() {
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["order_date"], json!({ "order_date": "quarter" })),
    ]);
    let tab = drill(&doc, json!({ "order_date": "2026-10-01" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-10-01", "2027-01-01")[..]
    );
    assert_eq!(tab.name, "Sales – Q4 2026");
    let tab = drill(&doc, json!({ "order_date": "2026-05-17" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-04-01", "2026-07-01")[..]
    );
}

#[test]
fn day_and_year_buckets() {
    let day = doc_with(vec![
        data_tab(),
        pivot(&["order_date"], json!({ "order_date": "day" })),
    ]);
    let tab = drill(&day, json!({ "order_date": "2026-02-28" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-02-28", "2026-03-01")[..]
    );
    assert_eq!(tab.name, "Sales – 2026-02-28");
    let year = doc_with(vec![
        data_tab(),
        pivot(&["order_date"], json!({ "order_date": "year" })),
    ]);
    let tab = drill(&year, json!({ "order_date": "2026-01-01" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_date", "2026-01-01", "2027-01-01")[..]
    );
    assert_eq!(tab.name, "Sales – 2026");
}

#[test]
fn timestamp_buckets_bound_with_timestamps() {
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["order_ts"], json!({ "order_ts": "month" })),
    ]);
    let tab = drill(&doc, json!({ "order_ts": "2026-03-01 00:00:00.000" })).unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_ts", "2026-03-01 00:00:00", "2026-04-01 00:00:00")[..]
    );
    // A zoned value is read in the session's zone before it is bucketed.
    let bkk: Tz = "Asia/Bangkok".parse().unwrap();
    let tab = drill_tab(
        &doc,
        "p1",
        &cell(json!({ "order_ts": "2026-02-28T20:00:00Z" })),
        &cols(),
        bkk,
    )
    .unwrap();
    assert_eq!(
        tab.filters[1..],
        date_bounds("order_ts", "2026-03-01 00:00:00", "2026-04-01 00:00:00")[..]
    );
}

#[test]
fn a_date_field_without_a_unit_is_an_eq_key() {
    let doc = doc_with(vec![data_tab(), pivot(&["order_date"], json!({}))]);
    let tab = drill(&doc, json!({ "order_date": "2026-03-05" })).unwrap();
    assert_eq!(
        tab.filters[1],
        f("order_date", FilterOp::Eq, &["2026-03-05"])
    );
    assert_eq!(tab.name, "Sales – 2026-03-05");
}

#[test]
fn a_total_cell_filters_only_the_keys_it_has() {
    let doc = std_doc();
    let tab = drill(&doc, json!({ "region": "North" })).unwrap();
    assert_eq!(
        tab.filters,
        vec![paid(), f("region", FilterOp::Eq, &["North"])]
    );
    assert_eq!(tab.name, "Sales – North");
    // The grand total: only the pivot's own filters.
    let tab = drill(&doc, json!({})).unwrap();
    assert_eq!(tab.filters, vec![paid()]);
    assert_eq!(tab.name, "Sales – All");
}

#[test]
fn keys_follow_the_pivot_field_order_not_the_cell_order() {
    let doc = doc_with(vec![data_tab(), pivot(&["status", "region"], json!({}))]);
    // BTreeMap order would put region first.
    let tab = drill(&doc, json!({ "region": "N", "status": "open" })).unwrap();
    assert_eq!(
        tab.filters,
        vec![
            paid(),
            f("status", FilterOp::Eq, &["open"]),
            f("region", FilterOp::Eq, &["N"])
        ]
    );
    assert_eq!(tab.name, "Sales – open, N");
}

#[test]
fn name_is_trimmed_to_31_characters_and_deduplicated() {
    let doc = std_doc();
    let long = "Northern territories and islands";
    let tab = drill(&doc, json!({ "region": long })).unwrap();
    assert_eq!(tab.name.chars().count(), 31, "{}", tab.name);
    assert!(
        tab.name.starts_with("Sales – Northern territories"),
        "{}",
        tab.name
    );
    assert!(!tab.name.ends_with(' '), "{:?}", tab.name);

    // An existing tab of that name (any case) → " (2)", then " (3)".
    let mut taken = data_tab();
    taken["key"] = json!("t2");
    taken["name"] = json!("SALES – NORTH");
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["region", "order_date"], json!({ "order_date": "month" })),
        taken.clone(),
    ]);
    let tab = drill(&doc, json!({ "region": "North" })).unwrap();
    assert_eq!(tab.name, "Sales – North (2)");
    let mut taken2 = taken.clone();
    taken2["key"] = json!("t3");
    taken2["name"] = json!("Sales – North (2)");
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["region", "order_date"], json!({ "order_date": "month" })),
        taken,
        taken2,
    ]);
    let tab = drill(&doc, json!({ "region": "North" })).unwrap();
    assert_eq!(tab.name, "Sales – North (3)");

    // A long de-duplicated name still fits in 31 characters.
    let first = drill(&std_doc(), json!({ "region": long })).unwrap();
    let mut clash = data_tab();
    clash["key"] = json!("t2");
    clash["name"] = json!(first.name);
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["region", "order_date"], json!({ "order_date": "month" })),
        clash,
    ]);
    let tab = drill(&doc, json!({ "region": long })).unwrap();
    assert_eq!(tab.name.chars().count(), 31, "{}", tab.name);
    assert!(tab.name.ends_with(" (2)"), "{}", tab.name);
}

#[test]
fn control_characters_in_a_value_never_reach_the_name() {
    let tab = drill(&std_doc(), json!({ "region": "a\nb\tc" })).unwrap();
    assert_eq!(tab.name, "Sales – a b c");
    // ...but the filter keeps the exact value.
    assert_eq!(tab.filters[1], f("region", FilterOp::Eq, &["a\nb\tc"]));
}

#[test]
fn unknown_key_is_field_missing() {
    let err = drill(&std_doc(), json!({ "regoin": "North" })).unwrap_err();
    assert_eq!(
        err,
        DrillError::Viz(VizError::FieldMissing(vec!["regoin".into()]))
    );
    assert_eq!(err.code(), "viz_field_missing");
}

#[test]
fn a_source_field_that_is_not_a_row_or_column_is_invalid_input() {
    let err = drill(&std_doc(), json!({ "status": "paid" })).unwrap_err();
    assert_eq!(err, DrillError::NotADimension("status".into()));
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(
        err.message(&cols(), "Sales"),
        "Status is not a row or column of this pivot."
    );
}

#[test]
fn a_pivot_field_gone_from_the_source_is_field_missing_with_its_sentence() {
    let mut c = cols();
    c.retain(|c| c.id != "region");
    let err = drill_tab(
        &std_doc(),
        "p1",
        &cell(json!({ "region": "North" })),
        &c,
        utc(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        DrillError::Viz(VizError::FieldMissing(vec!["region".into()]))
    );
    assert_eq!(
        err.message(&c, "Sales"),
        "This pivot uses region, which is no longer in Sales. Remove it or pick another field."
    );
}

/// A pivot like `std_doc`'s whose own filters are `filters`, and the source tab's are `src`.
fn doc_with_filters(filters: Value, src: Value) -> WorkbookDoc {
    let mut data = data_tab();
    data["filters"] = src;
    let mut p = pivot(&["region"], json!({}));
    p["viz"]["filters"] = filters;
    doc_with(vec![data, p])
}

#[test]
fn a_pivot_filter_on_a_dropped_column_is_field_missing_not_a_wider_drill() {
    // QA S3 (S4 B2): the drill tab goes through `plan_tab`, which skips stale filters, so a
    // copied pivot filter on a dropped column would open more rows than the pivot cell counts.
    let mut c = cols();
    c.retain(|c| c.id != "status");
    let err = drill_tab(
        &std_doc_region_only(),
        "p1",
        &cell(json!({ "region": "North" })),
        &c,
        utc(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        DrillError::Viz(VizError::FieldMissing(vec!["status".into()]))
    );
    assert_eq!(err.code(), "viz_field_missing");
    assert_eq!(
        err.message(&c, "Sales"),
        "This pivot uses status, which is no longer in Sales. Remove it or pick another field."
    );
    // A cell key gone too: both are named, the key first.
    c.retain(|c| c.id != "region");
    let err = drill_tab(
        &std_doc_region_only(),
        "p1",
        &cell(json!({ "region": "North" })),
        &c,
        utc(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        DrillError::Viz(VizError::FieldMissing(vec![
            "region".into(),
            "status".into()
        ]))
    );
}

fn std_doc_region_only() -> WorkbookDoc {
    doc_with_filters(
        json!([{ "column": "status", "op": "eq", "values": ["paid"] }]),
        json!([]),
    )
}

#[test]
fn a_pivot_filter_on_a_broken_calculated_column_is_field_missing() {
    let mut c = cols();
    for col in c.iter_mut().filter(|c| c.id == "c_net") {
        col.error = Some(egret_sheets::dto::ColumnError {
            code: "ref".into(),
            message: "broken".into(),
        });
    }
    let doc = doc_with_filters(
        json!([{ "column": "c_net", "op": "gt", "values": ["10"] }]),
        json!([]),
    );
    let err = drill_tab(&doc, "p1", &cell(json!({ "region": "N" })), &c, utc()).unwrap_err();
    assert_eq!(
        err,
        DrillError::Viz(VizError::FieldMissing(vec!["c_net".into()]))
    );
}

#[test]
fn a_pivot_filter_is_compiled_strictly_a_bad_value_is_invalid_input() {
    let doc = doc_with_filters(
        json!([{ "column": "revenue", "op": "gt", "values": ["lots"] }]),
        json!([]),
    );
    let err = drill(&doc, json!({ "region": "N" })).unwrap_err();
    assert!(
        matches!(err, DrillError::Viz(VizError::Unsupported(_))),
        "{err:?}"
    );
    assert_eq!(err.code(), "invalid_input");
}

#[test]
fn live_pivot_filters_still_copy_and_a_source_tabs_own_stale_filter_stays_skipped() {
    // The source tab's filter names a dropped column: the open path skips it (S4 §4.7) and the
    // drill never copies source filters, so it does not refuse.
    let doc = doc_with_filters(
        json!([
            { "column": "status", "op": "eq", "values": ["paid"] },
            { "column": "c_net", "op": "gt", "values": ["10"] }
        ]),
        json!([{ "column": "gone", "op": "eq", "values": ["x"] }]),
    );
    let tab = drill(&doc, json!({ "region": "N" })).unwrap();
    assert_eq!(
        tab.filters,
        vec![
            paid(),
            f("c_net", FilterOp::Gt, &["10"]),
            f("region", FilterOp::Eq, &["N"]),
        ]
    );
}

#[test]
fn not_a_pivot_and_source_missing() {
    let doc = std_doc();
    let err = drill_tab(&doc, "t1", &cell(json!({})), &cols(), utc()).unwrap_err();
    assert_eq!(err, DrillError::NotAPivot);
    assert_eq!(err.code(), "invalid_input");
    let err = drill_tab(&doc, "zz", &cell(json!({})), &cols(), utc()).unwrap_err();
    assert_eq!(err, DrillError::NotAPivot);
    let doc = doc_with(vec![pivot(&["region"], json!({}))]);
    let err = drill(&doc, json!({ "region": "N" })).unwrap_err();
    assert_eq!(err, DrillError::SourceMissing);
    assert_eq!(err.code(), "viz_source_missing");
    assert_eq!(
        err.message(&cols(), ""),
        "The data tab this chart uses was deleted."
    );
    // A pivot reading another pivot (never valid) is not a data source either.
    let mut p2 = pivot(&["region"], json!({}));
    p2["key"] = json!("p2");
    p2["viz"]["source"] = json!({ "pivot": "p1" });
    let doc = doc_with(vec![data_tab(), pivot(&["region"], json!({})), p2]);
    let err = drill_tab(&doc, "p2", &cell(json!({})), &cols(), utc()).unwrap_err();
    assert_eq!(err, DrillError::SourceMissing);
}

#[test]
fn values_must_fit_the_field_type() {
    let doc = doc_with(vec![
        data_tab(),
        pivot(&["revenue", "paid", "region"], json!({})),
    ]);
    let ok = drill(&doc, json!({ "revenue": 12.5, "paid": true, "region": 7 })).unwrap();
    assert_eq!(
        ok.filters[1..],
        [
            f("revenue", FilterOp::Eq, &["12.5"]),
            f("paid", FilterOp::Eq, &["true"]),
            f("region", FilterOp::Eq, &["7"]),
        ]
    );
    // DECIMAL arrives as a string (spec §7.2).
    let ok = drill(&doc, json!({ "revenue": "12.50" })).unwrap();
    assert_eq!(ok.filters[1], f("revenue", FilterOp::Eq, &["12.50"]));
    for bad in [
        json!({ "revenue": "abc" }),
        json!({ "revenue": "1; DROP TABLE x" }),
        json!({ "paid": "maybe" }),
        json!({ "region": { "a": 1 } }),
        json!({ "region": [1] }),
    ] {
        let key = bad.as_object().unwrap().keys().next().unwrap().clone();
        assert_eq!(
            drill(&doc, bad.clone()).unwrap_err(),
            DrillError::BadValue(key),
            "{bad}"
        );
    }
    let d = std_doc();
    for bad in ["2026-13-01", "March", "", "2026-03-01'; --"] {
        assert_eq!(
            drill(&d, json!({ "order_date": bad })).unwrap_err(),
            DrillError::BadValue("order_date".into()),
            "{bad}"
        );
    }
}

#[test]
fn too_many_keys_and_oversized_values_are_refused() {
    let doc = std_doc();
    let mut many = serde_json::Map::new();
    for i in 0..8 {
        many.insert(format!("k{i}"), json!("x"));
    }
    assert_eq!(
        drill(&doc, Value::Object(many)).unwrap_err(),
        DrillError::TooManyKeys
    );
    let huge = "x".repeat(4097);
    assert_eq!(
        drill(&doc, json!({ "region": huge })).unwrap_err(),
        DrillError::BadValue("region".into())
    );
    let fits = "x".repeat(4096);
    assert!(drill(&doc, json!({ "region": fits })).is_ok());
}

#[test]
fn masked_and_calculated_dimensions_drill_on_what_the_viewer_sees() {
    let mut c = cols();
    c[0].masked = Some(true);
    let doc = doc_with(vec![data_tab(), pivot(&["region", "c_net"], json!({}))]);
    let tab = drill_tab(
        &doc,
        "p1",
        &cell(json!({ "region": "****", "c_net": "1.5" })),
        &c,
        utc(),
    )
    .unwrap();
    assert_eq!(
        tab.filters[1..],
        [
            f("region", FilterOp::Eq, &["****"]),
            f("c_net", FilterOp::Eq, &["1.5"]),
        ]
    );
    // A broken calculated column is not a field.
    let mut broken = cols();
    broken[6].error = Some(egret_sheets::dto::ColumnError {
        code: "calc_invalid".into(),
        message: "Bad formula.".into(),
    });
    let err = drill_tab(&doc, "p1", &cell(json!({ "c_net": "1" })), &broken, utc()).unwrap_err();
    assert_eq!(
        err,
        DrillError::Viz(VizError::FieldMissing(vec!["c_net".into()]))
    );
}

/// The drilled filters compile with every value bound: no user text in the SQL.
#[test]
fn injection_values_stay_in_params() {
    let doc = doc_with(vec![data_tab(), pivot(&["region", "status"], json!({}))]);
    let evil = [
        "'; DROP TABLE x; --",
        "?",
        "a;b",
        "x\"y",
        "’ — 北京 ü",
        "/* c */",
        "\\",
    ];
    let types: HashMap<String, ColumnType> = cols()
        .into_iter()
        .filter(|c| !c.calc)
        .map(|c| (c.id, c.ty))
        .collect();
    for v in evil {
        let tab = drill(&doc, json!({ "region": v, "status": null })).unwrap();
        assert_eq!(tab.filters[1], f("region", FilterOp::Eq, &[v]));
        let clause = filters::compile(&tab.filters, &types).unwrap();
        assert_eq!(
            clause.sql, "\"status\" = ? AND \"region\" = ? AND \"status\" IS NULL",
            "{v}"
        );
        assert_eq!(
            clause.params,
            vec![Param::Str("paid".into()), Param::Str(v.into())]
        );
    }
}

#[test]
fn error_codes_and_sentences() {
    let c = cols();
    assert_eq!(DrillError::TooManyKeys.code(), "invalid_input");
    assert_eq!(
        DrillError::BadValue("order_date".into()).message(&c, "Sales"),
        "That value does not fit Order date."
    );
    assert_eq!(
        DrillError::TooManyKeys.message(&c, "Sales"),
        "A pivot cell has at most 7 row and column fields."
    );
    assert_eq!(
        DrillError::NotAPivot.message(&c, "Sales"),
        "Drill-through works on pivot tabs."
    );
}

// ── part 2: the route ───────────────────────────────────────────────────────

mod route {
    use std::sync::{Arc, Mutex as StdMutex};

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Router;
    use egret_audit::{AuditEvent, AuditSink};
    use egret_auth::pdp::CedarPdp;
    use egret_auth::session::SessionService;
    use egret_core::{ColumnMeta as EngineColumn, Error, TabularResult, UserId};
    use egret_metastore::Db;
    use egret_query_api::{Limits, Param, QueryExecPort};
    use egret_sheets::session::{SessionClaims, SessionSigner};
    use egret_sheets::{sheets_app, SheetsApiState};
    use serde_json::{json, Value};
    use tokio::sync::Mutex;
    use tower::ServiceExt;
    use uuid::Uuid;

    const SECRET: &[u8] = b"s3-b6-drill-secret";

    #[derive(Debug, Clone)]
    struct Call {
        principal: Uuid,
        sql: String,
    }

    struct FakeEngine {
        log: StdMutex<Vec<Call>>,
        columns: StdMutex<Vec<EngineColumn>>,
        forbid: StdMutex<bool>,
    }

    fn ecol(name: &str, ty: &str) -> EngineColumn {
        EngineColumn {
            name: name.into(),
            ty: ty.into(),
        }
    }

    #[async_trait::async_trait]
    impl QueryExecPort for FakeEngine {
        async fn describe_as(
            &self,
            _ws: Uuid,
            _db: Uuid,
            principal: UserId,
            sql: &str,
        ) -> Result<Vec<EngineColumn>, Error> {
            self.log.lock().unwrap().push(Call {
                principal: principal.0,
                sql: format!("DESCRIBE {sql}"),
            });
            if *self.forbid.lock().unwrap() {
                return Err(Error::Forbidden);
            }
            Ok(self.columns.lock().unwrap().clone())
        }

        async fn execute_as(
            &self,
            ws: Uuid,
            db: Uuid,
            principal: UserId,
            sql: &str,
            limits: Limits,
        ) -> Result<TabularResult, Error> {
            self.execute_as_with_params(ws, db, principal, sql, &[], limits)
                .await
        }

        async fn current_snapshot_as_service(
            &self,
            _ws: Uuid,
            _db: Uuid,
            _catalog: &str,
            _schema: &str,
            _table: &str,
            _timeout: std::time::Duration,
        ) -> Result<Option<i64>, Error> {
            Ok(Some(42))
        }

        async fn execute_as_with_params(
            &self,
            _ws: Uuid,
            _db: Uuid,
            principal: UserId,
            sql: &str,
            _params: &[Param],
            _limits: Limits,
        ) -> Result<TabularResult, Error> {
            self.log.lock().unwrap().push(Call {
                principal: principal.0,
                sql: sql.to_string(),
            });
            Err(Error::InvalidInput(format!("unexpected statement: {sql}")))
        }

        /// The columns never change here.
        async fn schema_log_as_service(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            _: std::time::Duration,
        ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
            let line = |id| egret_query_api::SchemaLogLine {
                snapshot: Some(id),
                schema: Some(0),
                entries: 1,
            };
            Ok((0..1_000).map(line).collect())
        }
    }

    struct Fixture {
        db: Db,
        app: Router,
        slug: String,
        database: Uuid,
        owner: Uuid,
        viewer: Uuid,
        outsider: Uuid,
        owner_tok: String,
        viewer_tok: String,
        outsider_tok: String,
        engine: Arc<FakeEngine>,
        signer: SessionSigner,
        audit: Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>,
    }

    async fn seed_user(db: &Db) -> Uuid {
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap()
    }

    async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
             WHERE r.scope = 'workspace' AND r.name = $3 ON CONFLICT DO NOTHING",
        )
        .bind(ws)
        .bind(uid)
        .bind(role)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    async fn grant_object(db: &Db, workbook: Uuid, principal: Uuid, role: &str) {
        sqlx::query(
            "INSERT INTO access_grants \
               (principal_type, principal_id, role_id, scope_type, scope_id, object_type) \
             SELECT 'user', $2, r.id, 'object', $1, 'sheet' FROM roles r \
             WHERE r.scope = 'workspace' AND r.name = $3",
        )
        .bind(workbook)
        .bind(principal)
        .bind(role)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
        sessions
            .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
            .await
            .unwrap()
            .token
    }

    async fn fixture() -> Fixture {
        let url = egret_test_db::url().await.expect("DATABASE_URL");
        let db = Db::connect(&url, 5).await.unwrap();
        db.migrate().await.unwrap();
        let owner = seed_user(&db).await;
        let viewer = seed_user(&db).await;
        let outsider = seed_user(&db).await;
        let slug = format!("ws-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Drill', $2, 'active') RETURNING id",
        )
        .bind(&slug)
        .bind(owner)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        add_member(&db, ws, owner, "ws_editor").await;
        add_member(&db, ws, viewer, "ws_viewer").await;
        let database: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
             VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
        )
        .bind(ws)
        .bind(format!("db_{}", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .unwrap(),
        );
        let sessions = SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        );
        let (sink, rx) = AuditSink::new(4096);
        let engine = Arc::new(FakeEngine {
            log: StdMutex::new(Vec::new()),
            columns: StdMutex::new(vec![
                ecol("region", "varchar"),
                ecol("status", "varchar"),
                ecol("revenue", "decimal(12, 2)"),
                ecol("order_date", "date"),
            ]),
            forbid: StdMutex::new(false),
        });
        let signer = SessionSigner::new(SECRET);
        let st = SheetsApiState {
            db: db.clone(),
            sessions: sessions.clone(),
            workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
            authz: egret_workspace::rbac::Authorizer::new(db.clone()),
            pdp,
            audit: sink,
            exec: engine.clone(),
            signer: signer.clone(),
            windows: Default::default(),
            hub: Default::default(),
            sheets: Default::default(),
        };
        Fixture {
            owner_tok: token_for(&sessions, owner).await,
            viewer_tok: token_for(&sessions, viewer).await,
            outsider_tok: token_for(&sessions, outsider).await,
            db,
            app: sheets_app(st),
            slug,
            database,
            owner,
            viewer,
            outsider,
            engine,
            signer,
            audit: Mutex::new(rx),
        }
    }

    impl Fixture {
        async fn post(&self, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, Value) {
            let mut req = Request::builder()
                .method("POST")
                .uri(format!("/v1/ws/{}/sheets{path}", self.slug))
                .header("Cookie", format!("egret_session={tok}"));
            let body = match body {
                Some(b) => {
                    req = req.header("content-type", "application/json");
                    Body::from(b.to_string())
                }
                None => Body::empty(),
            };
            let resp = self
                .app
                .clone()
                .oneshot(req.body(body).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        }

        fn doc(&self) -> Value {
            let mut data = super::data_tab();
            data["source"]["database_id"] = json!(self.database);
            data["calculated"] = json!([]);
            data["filters"] = json!([]);
            data["sort"] = json!([]);
            json!({ "schema": 1, "active_tab": "t1", "tabs": [
                data,
                super::pivot(&["region", "order_date"], json!({ "order_date": "month" })),
            ]})
        }

        /// A workbook whose version 1 holds the data tab and the pivot. The pivot is written
        /// straight into the version row: saving pivot tabs through `PUT` is B4's.
        async fn workbook(&self) -> Uuid {
            let mut plain = self.doc();
            plain["tabs"].as_array_mut().unwrap().truncate(1);
            let (s, v) = self
                .post(
                    "",
                    &self.owner_tok,
                    Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": plain })),
                )
                .await;
            assert_eq!(s, StatusCode::CREATED, "{v}");
            let id = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
            sqlx::query(
                "UPDATE sheets.workbook_versions SET doc = $2 WHERE workbook_id = $1 AND version = 1",
            )
            .bind(id)
            .bind(self.doc())
            .execute(&self.db.pool)
            .await
            .unwrap();
            id
        }

        /// The data tab's session, as `open` of the pivot hands it out (spec §6.2).
        async fn open(&self, wb: Uuid, tok: &str) -> String {
            let (s, v) = self.post(&format!("/{wb}/tabs/t1/open"), tok, None).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v["session"].as_str().expect("pinned session").to_string()
        }

        async fn drill(&self, wb: Uuid, tab: &str, tok: &str, body: Value) -> (StatusCode, Value) {
            self.post(&format!("/{wb}/tabs/{tab}/viz/drill"), tok, Some(body))
                .await
        }

        async fn drain_audit(&self) -> Vec<AuditEvent> {
            let mut rx = self.audit.lock().await;
            let mut out = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                out.push(ev);
            }
            out
        }
    }

    #[tokio::test]
    async fn a_reader_gets_the_drilled_tab_and_it_is_audited_without_values() {
        let f = fixture().await;
        let wb = f.workbook().await;
        let session = f.open(wb, &f.viewer_tok).await;
        f.engine.log.lock().unwrap().clear();
        f.drain_audit().await;
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.viewer_tok,
                json!({ "session": session, "cell": { "region": "North-secret", "order_date": "2026-03-01" } }),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let tab = &v["tab"];
        assert_eq!(tab["kind"], json!("data"));
        assert_eq!(tab["source"]["table"], json!("orders"));
        assert_eq!(
            tab["filters"],
            json!([
                { "column": "status", "op": "eq", "values": ["paid"] },
                { "column": "region", "op": "eq", "values": ["North-secret"] },
                { "column": "order_date", "op": "ge", "values": ["2026-03-01"] },
                { "column": "order_date", "op": "lt", "values": ["2026-04-01"] },
            ])
        );
        assert_eq!(tab["name"], json!("Sales – North-secret, Mar 2026"));
        assert!(tab.get("viz").is_none(), "{tab}");
        // Nothing evaluated: at most the viewer's own DESCRIBE, never a data statement.
        for c in f.engine.log.lock().unwrap().iter() {
            assert!(c.sql.starts_with("DESCRIBE "), "{}", c.sql);
            assert_eq!(c.principal, f.viewer, "{}", c.sql);
        }
        // Not saved: the workbook still has two tabs.
        let (_, wbv) = f
            .post(&format!("/{wb}/tabs/t1/open"), &f.viewer_tok, None)
            .await;
        assert!(wbv.is_object());
        let n: i32 = sqlx::query_scalar(
            "SELECT jsonb_array_length(doc->'tabs') FROM sheets.workbook_versions \
             WHERE workbook_id = $1 ORDER BY version DESC LIMIT 1",
        )
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        assert_eq!(n, 2);
        let drills: Vec<(String, Option<String>, Value)> = f
            .drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                AuditEvent::Mutation {
                    action,
                    resource_id,
                    detail,
                    ..
                } if action == "sheet.drill" => Some((action, resource_id, detail)),
                _ => None,
            })
            .collect();
        assert_eq!(drills.len(), 1, "{drills:?}");
        let (_, resource_id, detail) = &drills[0];
        assert_eq!(resource_id.as_deref(), Some(wb.to_string().as_str()));
        assert_eq!(detail["tab"], json!("p1"));
        assert_eq!(detail["fields"], json!(2));
        assert_eq!(detail["version"], json!(1));
        let text = serde_json::to_string(detail).unwrap();
        assert!(
            !text.contains("North-secret") && !text.contains("2026-03"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn the_route_answers_400_for_unknown_fields_non_dimensions_and_bad_cells() {
        let f = fixture().await;
        let wb = f.workbook().await;
        let session = f.open(wb, &f.owner_tok).await;
        let cases = [
            (json!({ "regoin": "N" }), "viz_field_missing"),
            (json!({ "status": "paid" }), "invalid_input"),
            (json!({ "order_date": "not a date" }), "invalid_input"),
            (
                json!({ "a": 1, "b": 1, "c": 1, "d": 1, "e": 1, "f": 1, "g": 1, "h": 1 }),
                "invalid_input",
            ),
            (json!({ "region": "x".repeat(5000) }), "invalid_input"),
        ];
        for (cell, code) in cases {
            let (s, v) = f
                .drill(
                    wb,
                    "p1",
                    &f.owner_tok,
                    json!({ "session": session, "cell": cell }),
                )
                .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{cell}: {v}");
            assert_eq!(v["code"], json!(code), "{cell}: {v}");
            assert!(!v.to_string().contains("SELECT"), "{v}");
        }
        let (_, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": session, "cell": { "regoin": "N" } }),
            )
            .await;
        assert_eq!(v["details"]["fields"], json!(["regoin"]), "{v}");
        assert_eq!(
            v["error"],
            json!("This pivot uses regoin, which is no longer in Sales. Remove it or pick another field.")
        );
        let (_, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": session, "cell": { "status": "paid" } }),
            )
            .await;
        let sentence = v["error"].as_str().unwrap_or_default();
        assert!(
            sentence.ends_with("is not a row or column of this pivot."),
            "{v}"
        );
        // A data tab is not a pivot.
        let (s, v) = f
            .drill(
                wb,
                "t1",
                &f.owner_tok,
                json!({ "session": session, "cell": {} }),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["code"], json!("invalid_input"));
        // A body without a session or with a malformed cell.
        let (s, v) = f.drill(wb, "p1", &f.owner_tok, json!({ "cell": {} })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": session, "cell": [1] }),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }

    /// QA S3 (S4 B2): a pivot filter naming a column the source no longer has answers the
    /// pivot's own 400 `viz_field_missing`; no drill tab comes back to open wider than the cell.
    #[tokio::test]
    async fn a_pivot_filter_on_a_dropped_column_is_400_and_no_tab() {
        let f = fixture().await;
        let wb = f.workbook().await;
        let mut doc = f.doc();
        doc["tabs"][1]["viz"]["filters"] =
            json!([{ "column": "dropped_col", "op": "eq", "values": ["paid"] }]);
        sqlx::query(
            "UPDATE sheets.workbook_versions SET doc = $2 WHERE workbook_id = $1 AND version = 1",
        )
        .bind(wb)
        .bind(&doc)
        .execute(&f.db.pool)
        .await
        .unwrap();
        let session = f.open(wb, &f.viewer_tok).await;
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.viewer_tok,
                json!({ "session": session, "cell": { "region": "North" } }),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["code"], json!("viz_field_missing"), "{v}");
        assert_eq!(v["details"]["fields"], json!(["dropped_col"]), "{v}");
        assert!(v.get("tab").is_none(), "{v}");
    }

    #[tokio::test]
    async fn non_readers_bad_paths_and_foreign_sessions_get_nothing() {
        let f = fixture().await;
        let wb = f.workbook().await;
        let session = f.open(wb, &f.owner_tok).await;
        let body = json!({ "session": session, "cell": { "region": "N" } });
        // A guest of another workbook may not read this one.
        let other = f.workbook().await;
        grant_object(&f.db, other, f.outsider, "ws_viewer").await;
        let (s, v) = f.drill(wb, "p1", &f.outsider_tok, body.clone()).await;
        assert!(
            s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
            "{s}: {v}"
        );
        assert!(v.get("tab").is_none(), "{v}");
        // The read check comes first: a tampered session or a missing tab tells a non-reader
        // nothing about the workbook (no `invalid_session`, no tab-level 404 vs 400).
        for (tab, sess) in [
            ("p1", json!("x.y.z")),
            ("t1", json!(session)),
            ("zz", json!("x.y.z")),
        ] {
            let (s, v) = f
                .drill(
                    wb,
                    tab,
                    &f.outsider_tok,
                    json!({ "session": sess, "cell": { "region": "N" } }),
                )
                .await;
            assert!(
                s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
                "{tab}: {s}: {v}"
            );
            assert_ne!(v["code"], json!("invalid_session"), "{v}");
            assert_ne!(v["code"], json!("invalid_input"), "{v}");
        }
        let (s_zz, _) = f.drill(wb, "zz", &f.outsider_tok, body.clone()).await;
        let (s_p1, _) = f.drill(wb, "p1", &f.outsider_tok, body.clone()).await;
        assert_eq!(s_zz, s_p1, "a non-reader cannot probe tab keys");
        // A guest of this workbook may drill with their own session.
        grant_object(&f.db, wb, f.outsider, "ws_viewer").await;
        let own = f.open(wb, &f.outsider_tok).await;
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.outsider_tok,
                json!({ "session": own, "cell": { "region": "N" } }),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        // ...but not with the owner's session.
        let (s, v) = f.drill(wb, "p1", &f.outsider_tok, body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
        assert_eq!(v["code"], json!("session_forbidden"));
        // A session of another workbook.
        let foreign = f.open(other, &f.owner_tok).await;
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": foreign, "cell": {} }),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["code"], json!("invalid_session"));
        // A tampered session.
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": "x.y.z", "cell": {} }),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["code"], json!("invalid_session"));
        // Unknown and over-long tab keys, unknown workbook.
        let long = "p".repeat(300);
        for tab in ["zz", long.as_str()] {
            let (s, v) = f.drill(wb, tab, &f.owner_tok, body.clone()).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{tab}: {v}");
        }
        let (s, _) = f
            .drill(Uuid::new_v4(), "p1", &f.owner_tok, body.clone())
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // No access to the source → 403 source_forbidden, no engine text.
        *f.engine.forbid.lock().unwrap() = true;
        let (s, v) = f.drill(wb, "p1", &f.owner_tok, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
        assert_eq!(v["code"], json!("source_forbidden"));
        let _ = (f.owner, f.signer.clone());
    }

    #[tokio::test]
    async fn an_expired_session_or_a_changed_source_is_410() {
        let f = fixture().await;
        let wb = f.workbook().await;
        let old = chrono::Utc::now() - chrono::Duration::days(2);
        let claims = SessionClaims::new(wb, "t1".into(), f.owner, 1, Default::default(), old);
        let token = f.signer.encode(&claims);
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": token, "cell": {} }),
            )
            .await;
        assert_eq!(s, StatusCode::GONE, "{v}");
        assert_eq!(v["code"], json!("session_expired"));
        // A token for this tab whose fingerprint no longer matches the tab.
        let stale = f.signer.encode(&SessionClaims::new(
            wb,
            "t1".into(),
            f.owner,
            1,
            Default::default(),
            chrono::Utc::now(),
        ));
        let (s, v) = f
            .drill(
                wb,
                "p1",
                &f.owner_tok,
                json!({ "session": stale, "cell": {} }),
            )
            .await;
        assert_eq!(s, StatusCode::GONE, "{v}");
    }
}
