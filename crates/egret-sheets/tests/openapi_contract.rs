//! OpenAPI contract for Egret Sheets (spec 2026-12-22-r5-sheets-s1-design.md §5–§6).
//!
//! The sheets routes live under `/api/v1/ws/{ws}/sheets`. `ColumnMeta` and `FilterOp`
//! already name schemas in `egret-core`/`egret-bi`; the sheets shapes are emitted as
//! `SheetColumnMeta` and `SheetFilterOp` so the merged document keeps both intact.

use std::collections::BTreeSet;

use chrono::{TimeZone, Utc};
use egret_sheets::{
    openapi, Cell, FilterOp, RowsRange, SummaryAll, SummaryRows, TabKind, TabSource, WindowRequest,
    WindowResponse, WorkbookDoc,
};
use serde_json::{json, Value};

const BASE: &str = "/api/v1/ws/{ws}/sheets";

fn doc() -> Value {
    serde_json::to_value(openapi()).expect("the OpenAPI fragment serialises")
}

fn ref_name(reference: &Value) -> Option<&str> {
    reference
        .as_str()
        .and_then(|s| s.strip_prefix("#/components/schemas/"))
}

fn referenced_schemas(op: &Value, schemas: &serde_json::Map<String, Value>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut queue = vec![op.clone()];
    let mut expanded = BTreeSet::new();
    while let Some(value) = queue.pop() {
        match value {
            Value::Object(map) => {
                if let Some(name) = map.get("$ref").and_then(ref_name) {
                    if found.insert(name.to_string()) && expanded.insert(name.to_string()) {
                        if let Some(schema) = schemas.get(name) {
                            queue.push(schema.clone());
                        }
                    }
                }
                for (key, child) in map {
                    if key != "$ref" {
                        queue.push(child);
                    }
                }
            }
            Value::Array(items) => queue.extend(items),
            _ => {}
        }
    }
    found
}

/// Every path + method in spec §6, with the schema names its request/response must reach.
const CONTRACT: &[(&str, &str, &[&str])] = &[
    ("get", "/api/v1/ws/{ws}/sheets", &["WorkbookSummary"]),
    (
        "post",
        "/api/v1/ws/{ws}/sheets",
        &["WorkbookDoc", "Workbook"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}",
        &["Workbook", "WorkbookDoc"],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}",
        &["WorkbookDoc", "Workbook"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/duplicate",
        &["Workbook"],
    ),
    ("post", "/api/v1/ws/{ws}/sheets/{id}/trash", &[]),
    ("post", "/api/v1/ws/{ws}/sheets/{id}/restore", &[]),
    ("delete", "/api/v1/ws/{ws}/sheets/{id}", &[]),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/versions",
        &["VersionSummary"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/versions/{v}",
        &["WorkbookDoc"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/versions/{v}/restore",
        &["Workbook"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
        &["OpenTabResponse", "SheetColumnMeta"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window",
        &["WindowRequest", "WindowResponse", "WindowBuilding", "Cell"],
    ),
    (
        "delete",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window-build",
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/count",
        &["CountResponse"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/summary",
        &["SummaryRequest", "SummaryResponse"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/edge",
        &["EdgeRequest", "EdgeResponse"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/refresh",
        &["OpenTabResponse"],
    ),
];

#[test]
fn every_spec_route_and_method_is_documented_with_its_schemas() {
    assert_eq!(
        CONTRACT.len(),
        18,
        "precondition: spec §6 has 18 operations"
    );
    let doc = doc();
    let paths = doc["paths"].as_object().expect("paths object");
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    assert!(!schemas.is_empty(), "the fragment has no component schemas");

    let mut problems = Vec::new();
    for (method, path, expected) in CONTRACT {
        let Some(op) = paths.get(*path).and_then(|item| item.get(*method)) else {
            problems.push(format!("{method} {path}: missing from the document"));
            continue;
        };
        let reached = referenced_schemas(op, schemas);
        for name in *expected {
            if !reached.contains(*name) {
                problems.push(format!(
                    "{method} {path}: request/response does not reference {name} (reached: {reached:?})"
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "OpenAPI contract violations:\n{}",
        problems.join("\n")
    );
}

#[test]
fn required_contract_schemas_exist() {
    let doc = doc();
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    let required = [
        "WorkbookSummary",
        "Workbook",
        "WorkbookDoc",
        "OpenTabResponse",
        "WindowRequest",
        "WindowResponse",
        "WindowBuilding",
        "CountResponse",
        "SummaryRequest",
        "SummaryResponse",
        "EdgeRequest",
        "EdgeResponse",
        "VersionSummary",
        "SheetColumnMeta",
        "Cell",
    ];
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|name| !schemas.contains_key(*name))
        .collect();
    assert!(missing.is_empty(), "missing schemas: {missing:?}");

    let column_meta = &schemas["SheetColumnMeta"];
    let mut properties: Vec<&String> = column_meta["properties"]
        .as_object()
        .expect("SheetColumnMeta properties")
        .keys()
        .collect();
    properties.sort();
    assert_eq!(
        properties,
        ["id", "key", "masked", "title", "type"],
        "SheetColumnMeta must be {{ id, title, type, key, masked }}"
    );
    // `masked` is always sent, and `null` when egret cannot tell.
    let required: Vec<&str> = column_meta["required"]
        .as_array()
        .expect("SheetColumnMeta required")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(required.contains(&"masked"), "{required:?}");
    assert_eq!(
        column_meta["properties"]["masked"]["type"],
        json!(["boolean", "null"])
    );
}

#[test]
fn put_requires_if_match_in_the_openapi_schema() {
    let doc = doc();
    let params = doc["paths"][format!("{BASE}/{{id}}")]["put"]["parameters"]
        .as_array()
        .expect("PUT /sheets/{id} declares parameters");
    let if_match = params
        .iter()
        .find(|p| p["name"] == "If-Match" && p["in"] == "header")
        .unwrap_or_else(|| {
            panic!("PUT /sheets/{{id}} has no If-Match header parameter: {params:?}")
        });
    assert_eq!(
        if_match["required"], true,
        "If-Match must be required on PUT /sheets/{{id}}: {if_match}"
    );
}

#[test]
fn cell_round_trips_every_tag() {
    let cases = [
        (
            Cell::N { v: "17.5".into() },
            json!({ "t": "n", "v": "17.5" }),
        ),
        (
            Cell::S { v: "MAIL".into() },
            json!({ "t": "s", "v": "MAIL" }),
        ),
        (Cell::B { v: true }, json!({ "t": "b", "v": true })),
        (
            Cell::D {
                v: "1995-03-14".into(),
            },
            json!({ "t": "d", "v": "1995-03-14" }),
        ),
        (
            Cell::Ts {
                v: "2026-12-21T10:15:00Z".into(),
            },
            json!({ "t": "ts", "v": "2026-12-21T10:15:00Z" }),
        ),
        (Cell::Null, json!({ "t": "null" })),
        (
            Cell::E {
                v: "#DIV/0!".into(),
            },
            json!({ "t": "e", "v": "#DIV/0!" }),
        ),
    ];
    for (cell, expected) in cases {
        let value = serde_json::to_value(&cell).expect("serialise cell");
        assert_eq!(value, expected, "serialising {cell:?}");
        let back: Cell = serde_json::from_value(expected.clone()).expect("deserialise cell");
        assert_eq!(back, cell, "round trip of {expected}");
    }
}

#[test]
fn decimal_cell_never_serialises_as_a_json_number() {
    let precision = "123456789012345678901234567890.1234567890";
    for raw in ["17.5", "-0.10", "0", precision] {
        let value = serde_json::to_value(Cell::N { v: raw.into() }).expect("serialise");
        assert_eq!(value["t"], "n");
        assert!(
            value["v"].is_string(),
            "n must serialise as a decimal string, never a number: {value}"
        );
        assert_eq!(value["v"], raw);
    }

    let response = WindowResponse {
        offset: 0,
        rows: vec![vec![Cell::N { v: "-0.10".into() }, Cell::Null]],
        total: None,
        total_exact: false,
        session: None,
        data_as_of: Utc.with_ymd_and_hms(2026, 12, 21, 10, 15, 0).unwrap(),
    };
    let value = serde_json::to_value(&response).expect("serialise window");
    assert!(
        value["rows"][0][0]["v"].is_string(),
        "n inside a window must stay a string: {value}"
    );
    assert!(value["total"].is_null(), "total is null while counting");
}

#[test]
fn window_limit_over_500_is_invalid_input() {
    let ok = WindowRequest {
        offset: 0,
        limit: 500,
        session: None,
    };
    assert!(ok.validate().is_ok(), "limit 500 is the boundary and valid");

    let err = WindowRequest {
        offset: 0,
        limit: 501,
        session: None,
    }
    .validate()
    .expect_err("limit 501 must be rejected");
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(err.field, "limit");
}

#[test]
fn workbook_doc_matches_the_spec_example() {
    let spec = json!({
      "schema": 1,
      "tabs": [
        {
          "key": "t1",
          "name": "Orders",
          "kind": "data",
          "source": {
            "type": "table",
            "database_id": "00000000-0000-0000-0000-000000000001",
            "catalog": "iceberg",
            "schema": "sales",
            "table": "orders"
          },
          "columns": [
            {
              "id": "l_orderkey",
              "label": null,
              "hidden": false,
              "width": 120,
              "format": { "kind": "number", "decimals": 0, "thousands": true }
            }
          ],
          "order": ["l_orderkey", "l_comment"],
          "frozen": { "columns": 1 },
          "sort": [{ "column": "l_shipdate", "dir": "desc" }],
          "filters": [{ "column": "l_returnflag", "op": "in", "values": ["R", "A"] }]
        }
      ],
      "active_tab": "t1"
    });
    let parsed: WorkbookDoc = serde_json::from_value(spec.clone()).expect("spec doc parses");
    assert_eq!(parsed.schema, 1);
    assert_eq!(parsed.tabs.len(), 1);
    assert_eq!(parsed.tabs[0].kind, TabKind::Data);
    assert!(matches!(parsed.tabs[0].source, TabSource::Table { .. }));
    assert_eq!(parsed.tabs[0].filters[0].op, FilterOp::In);
    assert_eq!(serde_json::to_value(&parsed).expect("serialise doc"), spec);
}

#[test]
fn summary_rows_accepts_range_or_all() {
    let range: SummaryRows = serde_json::from_value(json!({ "from": 10, "to": 20 })).unwrap();
    assert_eq!(range, SummaryRows::Range(RowsRange { from: 10, to: 20 }));
    assert_eq!(
        serde_json::to_value(&range).unwrap(),
        json!({ "from": 10, "to": 20 })
    );

    let all: SummaryRows = serde_json::from_value(json!("all")).unwrap();
    assert_eq!(all, SummaryRows::All(SummaryAll::All));
    assert_eq!(serde_json::to_value(&all).unwrap(), json!("all"));
}

#[test]
fn window_request_limit_and_count_bounds_are_in_the_schema() {
    let doc = doc();
    let schemas = &doc["components"]["schemas"];
    let window = &schemas["WindowRequest"]["properties"];
    assert_eq!(
        window["limit"]["minimum"], 1,
        "limit minimum must be 1: {}",
        window["limit"]
    );
    assert_eq!(
        window["limit"]["maximum"], 500,
        "limit maximum must be 500: {}",
        window["limit"]
    );
    assert_eq!(window["offset"]["minimum"], 0, "offset is >= 0");

    let progress = &schemas["WindowBuilding"]["properties"]["progress"];
    assert_eq!(progress["minimum"], 0, "progress is >= 0: {progress}");
    assert_eq!(progress["maximum"], 1, "progress is <= 1: {progress}");

    for (schema, field) in [
        ("EdgeRequest", "from_row"),
        ("EdgeResponse", "row"),
        ("CountResponse", "total"),
        ("SummaryResponse", "count"),
        ("TabColumn", "width"),
        ("FrozenConfig", "columns"),
    ] {
        let property = &schemas[schema]["properties"][field];
        assert_eq!(
            property["minimum"], 0,
            "{schema}.{field} must declare minimum 0: {property}"
        );
    }
    let rows = &schemas["RowsRange"]["properties"];
    assert_eq!(rows["from"]["minimum"], 0, "rows.from is >= 0");
    assert_eq!(rows["to"]["minimum"], 0, "rows.to is >= 0");
}

#[test]
fn cell_has_a_discriminator_on_t() {
    let doc = doc();
    let cell = &doc["components"]["schemas"]["Cell"];
    assert_eq!(
        cell["discriminator"]["propertyName"], "t",
        "Cell must declare a discriminator on t: {cell}"
    );
    let variants = cell["oneOf"].as_array().expect("Cell oneOf");
    assert_eq!(variants.len(), 7, "every cell tag has a variant");
    for variant in variants {
        let tag = &variant["properties"]["t"]["enum"][0];
        assert!(tag.is_string(), "variant must carry its t tag: {variant}");
    }
}

#[test]
fn feature_disabled_is_503_only_never_403() {
    let doc = doc();
    let paths = doc["paths"].as_object().expect("paths");
    let mut problems = Vec::new();
    for (path, item) in paths {
        for (method, op) in item.as_object().expect("path item") {
            if !["get", "post", "put", "delete", "patch"].contains(&method.as_str()) {
                continue;
            }
            let responses = &op["responses"];
            if let Some(forbidden) = responses.get("403") {
                let text = serde_json::to_string(forbidden).unwrap().to_lowercase();
                if text.contains("disabled") || text.contains("not enabled") {
                    problems.push(format!(
                        "{method} {path}: 403 must stay permission-only, not feature wording: {forbidden}"
                    ));
                }
            }
            let Some(unavailable) = responses.get("503") else {
                problems.push(format!("{method} {path}: missing 503 response"));
                continue;
            };
            if !serde_json::to_string(unavailable)
                .unwrap()
                .contains("sheets_not_enabled")
            {
                problems.push(format!(
                    "{method} {path}: 503 must name sheets_not_enabled: {unavailable}"
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "feature-switch wording violations:\n{}",
        problems.join("\n")
    );
}

#[test]
fn index_backed_routes_document_202_window_building() {
    let doc = doc();
    for route in ["window", "summary", "edge"] {
        let path = format!("{BASE}/{{id}}/tabs/{{tab}}/{route}");
        let accepted = &doc["paths"][&path]["post"]["responses"]["202"];
        let schema = &accepted["content"]["application/json"]["schema"]["$ref"];
        assert_eq!(
            ref_name(schema),
            Some("WindowBuilding"),
            "{path} must document 202 WindowBuilding: {accepted}"
        );
        assert!(
            accepted["headers"].get("Retry-After").is_some(),
            "{path} 202 must carry Retry-After: {accepted}"
        );
    }
    // Count never waits on an index build.
    let count = format!("{BASE}/{{id}}/tabs/{{tab}}/count");
    assert!(doc["paths"][&count]["post"]["responses"]
        .get("202")
        .is_none());
    // Nor does it answer a build failure: no `window_build_*` 503 on count.
    let unavailable = doc["paths"][&count]["post"]["responses"]["503"]["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        !unavailable.contains("`window_build_unavailable`")
            && !unavailable.contains("`window_build_too_large`"),
        "{unavailable}"
    );
}

fn op(doc: &Value, method: &str, path: &str) -> Value {
    doc["paths"][path][method].clone()
}

#[test]
fn sheets_settings_update_fields_are_non_nullable_and_at_least_one() {
    let doc = doc();
    let schema = &doc["components"]["schemas"]["SheetsSettingsUpdate"];
    assert!(schema.is_object(), "SheetsSettingsUpdate missing");
    for field in ["max_tabs", "window_max_rows", "copy_max_cells"] {
        let prop = &schema["properties"][field];
        assert_eq!(
            prop["type"],
            json!("integer"),
            "{field} not nullable: {prop}"
        );
        assert_eq!(prop["minimum"], json!(1), "{field} minimum 1: {prop}");
        assert!(prop.get("nullable").is_none(), "{field}: {prop}");
    }
    assert!(
        schema.get("required").is_none(),
        "a partial update: every field stays optional: {schema}"
    );
}

#[test]
fn etag_header_is_declared_on_get_put_and_restore_version() {
    let doc = doc();
    for (method, path) in [
        ("get", format!("{BASE}/{{id}}")),
        ("put", format!("{BASE}/{{id}}")),
        ("post", format!("{BASE}/{{id}}/versions/{{v}}/restore")),
    ] {
        let headers = &op(&doc, method, &path)["responses"]["200"]["headers"];
        let etag = &headers["ETag"];
        assert!(
            etag.is_object(),
            "{method} {path}: no ETag header: {headers}"
        );
        let text = etag["description"].as_str().unwrap_or("");
        assert!(
            text.contains("rev"),
            "{method} {path}: ETag is the workbook rev, not the history version: {text}"
        );
    }
}

#[test]
fn put_workbook_documents_413_and_428() {
    let doc = doc();
    let responses = &op(&doc, "put", &format!("{BASE}/{{id}}"))["responses"];
    let too_large = responses["413"]["description"].as_str().unwrap_or("");
    assert!(
        too_large.contains("payload_too_large"),
        "413 payload_too_large missing: {responses}"
    );
    assert!(responses["428"].is_object(), "428 missing: {responses}");
    // GET is not a write: no precondition or body-size responses.
    let get = &op(&doc, "get", &format!("{BASE}/{{id}}"))["responses"];
    assert!(
        get.get("413").is_none() && get.get("428").is_none(),
        "{get}"
    );
}
