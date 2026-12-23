//! S3 B1 edge cases for the frozen wire types (spec 2026-12-23-r5-sheets-s3-design.md §5,
//! §7.2). Every literal is hand-written JSON, never produced from the structs, so a renamed
//! field or tag fails here rather than round-tripping silently.

use egret_sheets::doc;
use egret_sheets::{
    CellRange, RangeSource, SheetTab, SheetViz, TabKind, VizRunResponse, VizSource, VizWarning,
    VizWarningCode,
};
use serde_json::{json, Value};

fn round_trip(literal: Value) -> VizSource {
    let parsed: VizSource = serde_json::from_value(literal.clone()).expect("parses");
    assert_eq!(serde_json::to_value(&parsed).unwrap(), literal);
    parsed
}

#[test]
fn every_viz_source_form_round_trips_from_a_hand_written_literal() {
    assert_eq!(
        round_trip(json!({ "tab": "t1" })),
        VizSource::Tab("t1".into())
    );
    assert_eq!(
        round_trip(json!({ "pivot": "t3" })),
        VizSource::Pivot("t3".into())
    );
    assert_eq!(
        round_trip(json!({ "range": { "tab": "t2",
            "range": { "r0": 0, "c0": 0, "r1": 12, "c1": 3 }, "headers": false } })),
        VizSource::Range(RangeSource {
            tab: "t2".into(),
            range: CellRange {
                r0: 0,
                c0: 0,
                r1: 12,
                c1: 3
            },
            headers: false,
        })
    );
}

#[test]
fn range_source_without_headers_means_headers() {
    let parsed: VizSource = serde_json::from_value(json!({ "range": { "tab": "t2",
        "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 } } }))
    .unwrap();
    let VizSource::Range(range) = parsed else {
        panic!("a range source")
    };
    assert!(range.headers);
}

/// A workbook doc with one tab whose `viz.source` is `source`.
fn doc_with_source(source: Value) -> Value {
    json!({
        "schema": 1,
        "active_tab": "t1",
        "tabs": [
            { "key": "t1", "name": "Orders", "kind": "data",
              "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                          "sql": "SELECT 1" } },
            { "key": "t3", "name": "By region", "kind": "pivot",
              "viz": { "source": source, "viz_type": "pivot_table",
                       "params": { "version": 2 }, "filters": [] } }
        ]
    })
}

#[test]
fn two_source_forms_at_once_are_refused_naming_viz_source() {
    let err = doc::parse(doc_with_source(json!({ "tab": "t1", "pivot": "t3" })))
        .expect_err("two forms are refused");
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(err.field, "tabs[1].viz.source", "{}", err.message);
}

#[test]
fn an_unknown_source_form_is_refused_naming_viz_source() {
    let err = doc::parse(doc_with_source(json!({ "table": "t1" }))).expect_err("refused");
    assert_eq!(err.field, "tabs[1].viz.source", "{}", err.message);
}

/// An S2 document in its stored, compact form: a data tab with a calculated column and a
/// sheet tab; no S3 fields.
const S2_DOC: &str = r#"{"schema":1,"tabs":[{"key":"t1","name":"Orders","kind":"data","source":{"type":"table","database_id":"00000000-0000-0000-0000-000000000001","catalog":"iceberg","schema":"sales","table":"orders"},"calculated":[{"id":"c_net","name":"Net","formula":"=[revenue]-[cost]"}],"columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]},{"key":"t2","name":"Plan","kind":"sheet","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]}],"active_tab":"t1"}"#;

#[test]
fn an_s2_doc_without_viz_re_serialises_byte_identical() {
    let parsed = doc::parse(serde_json::from_str(S2_DOC).unwrap()).expect("S2 doc parses");
    assert!(parsed.tabs.iter().all(|t| t.viz.is_none()));
    assert_eq!(serde_json::to_string(&parsed).unwrap(), S2_DOC);
}

#[test]
fn a_pivot_tab_literal_parses_into_sheet_viz() {
    let tab: SheetTab = serde_json::from_value(json!({
        "key": "t4", "name": "Revenue chart", "kind": "chart",
        "viz": { "source": { "pivot": "t3" }, "viz_type": "bar",
                 "params": { "version": 2, "spec": { "metrics": ["sum:revenue"] } },
                 "filters": [ { "column": "status", "op": "eq", "values": ["paid"] } ] }
    }))
    .unwrap();
    assert_eq!(tab.kind, TabKind::Chart);
    let viz: &SheetViz = tab.viz.as_ref().expect("viz");
    assert_eq!(viz.source, VizSource::Pivot("t3".into()));
    assert_eq!(viz.viz_type, "bar");
    assert_eq!(viz.params["spec"]["metrics"][0], "sum:revenue");
    assert_eq!(viz.filters[0].column, "status");
    let kind: TabKind = serde_json::from_value(json!("pivot")).unwrap();
    assert_eq!(kind, TabKind::Pivot);
}

#[test]
fn viz_warning_with_no_field_serialises_null_not_absent() {
    let warning = VizWarning {
        code: VizWarningCode::Masked,
        message: "Some values are masked for you".into(),
        field: None,
        count: None,
    };
    assert_eq!(
        serde_json::to_value(&warning).unwrap(),
        json!({ "code": "masked", "message": "Some values are masked for you",
                "field": null, "count": null })
    );
    let calc: VizWarning = serde_json::from_value(json!({ "code": "calc_errors",
        "message": "12 rows of Net have errors and are left out", "field": "c_net", "count": 12 }))
    .unwrap();
    assert_eq!(calc.code, VizWarningCode::CalcErrors);
    assert_eq!(calc.count, Some(12));
}

#[test]
fn viz_run_response_uses_the_spec_field_names() {
    let literal = json!({
        "columns": [{ "name": "region", "type": "varchar" }],
        "rows": [["North", "12.50"]],
        "truncated": false,
        "warnings": [{ "code": "too_many_rows", "message": "m", "field": null, "count": 10000 }],
        "masked_fields": ["email"],
        "data_as_of": "2026-12-23T00:00:00Z"
    });
    let parsed: VizRunResponse = serde_json::from_value(literal.clone()).unwrap();
    assert_eq!(parsed.masked_fields, ["email"]);
    assert_eq!(serde_json::to_value(&parsed).unwrap(), literal);
}

// Until B4 lands the doc rules (spec §5), a document may not carry pivot or chart tabs, nor
// a `viz` on a data or sheet tab: saved now, it could break B4's rules later.

#[test]
fn a_pivot_tab_is_refused_until_its_rules_exist() {
    let err = doc::parse(doc_with_source(json!({ "tab": "t1" }))).expect_err("refused");
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(err.field, "tabs[1].kind");
}

#[test]
fn a_viz_on_a_data_tab_is_refused() {
    let err = doc::parse(json!({
        "schema": 1, "active_tab": "t1",
        "tabs": [{ "key": "t1", "name": "Orders", "kind": "data",
                   "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                               "sql": "SELECT 1" },
                   "viz": { "source": { "tab": "t1" }, "viz_type": "bar", "params": {}, "filters": [] } }]
    }))
    .expect_err("refused");
    assert_eq!(err.field, "tabs[0].viz");
}
