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
    (
        "patch",
        "/api/v1/ws/{ws}/sheets/{id}/folder",
        &["WorkbookSetFolder", "Ack"],
    ),
    ("post", "/api/v1/ws/{ws}/sheets/{id}/bookmark", &["Ack"]),
    ("delete", "/api/v1/ws/{ws}/sheets/{id}/bookmark", &["Ack"]),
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
        21,
        "precondition: spec §6 has 18 operations + folder move + two bookmarks"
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
        "WorkbookSetFolder",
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
        ["calc", "error", "formula", "id", "key", "masked", "title", "type"],
        "SheetColumnMeta must be {{ id, title, type, key, masked, calc, formula, error }} (S2 §7.2)"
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
                m: None,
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
        cond: None,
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
    assert!(matches!(
        parsed.tabs[0].source,
        Some(TabSource::Table { .. })
    ));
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
    for field in [
        "max_tabs",
        "window_max_rows",
        "copy_max_cells",
        "max_cells",
        "max_calc_columns",
        "max_sheet_rows",
    ] {
        let prop = &schema["properties"][field];
        assert_eq!(
            prop["type"],
            json!("integer"),
            "{field} not nullable: {prop}"
        );
        assert_eq!(prop["minimum"], json!(1), "{field} minimum 1: {prop}");
        assert!(prop.get("nullable").is_none(), "{field}: {prop}");
    }
    let paste = &schema["properties"]["paste_from_data"];
    assert!(paste.get("nullable").is_none(), "paste_from_data: {paste}");
    let mode = &doc["components"]["schemas"]["PasteFromDataMode"];
    assert_eq!(mode["enum"], json!(["allow", "block"]), "{mode}");
    for field in [
        "max_cells",
        "max_calc_columns",
        "max_sheet_rows",
        "paste_from_data",
    ] {
        assert!(
            doc["components"]["schemas"]["SheetsSettingsResponse"]["required"]
                .as_array()
                .is_some_and(|r| r.contains(&json!(field))),
            "SheetsSettingsResponse.{field} required"
        );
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

// ── S2 contract (spec 2026-12-22-r5-sheets-s2-design.md §5, §5.1, §6.3, §7.2) ──

/// The S2 operations, with the schema names each must reach.
const S2_CONTRACT: &[(&str, &str, &[&str])] = &[
    ("get", "/api/v1/ws/{ws}/sheets/functions", &["FunctionDoc"]),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/formula/check",
        &["FormulaCheckRequest", "FormulaCheckResponse"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells",
        &[
            "ApplyOpsRequest",
            "ApplyOpsResponse",
            "CellOp",
            "CellRange",
            "SheetCell",
            "CellStyle",
        ],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells/read",
        &["CellRange", "SheetCell"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
        &["OpenTabResponse", "SheetSnapshot", "SheetCell", "CellStyle"],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}",
        &["WorkbookDoc", "CalcColumn"],
    ),
];

#[test]
fn s2_routes_are_documented_with_their_schemas() {
    let doc = doc();
    let paths = doc["paths"].as_object().expect("paths object");
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    let mut problems = Vec::new();
    for (method, path, expected) in S2_CONTRACT {
        let Some(op) = paths.get(*path).and_then(|item| item.get(*method)) else {
            problems.push(format!("{method} {path}: missing from the document"));
            continue;
        };
        let reached = referenced_schemas(op, schemas);
        for name in *expected {
            if !reached.contains(*name) {
                problems.push(format!("{method} {path}: does not reference {name}"));
            }
        }
    }
    for name in [
        "FunctionDoc",
        "FormulaCheckRequest",
        "FormulaCheckResponse",
        "CalcColumn",
        "SheetSnapshot",
        "SheetCell",
        "CellStyle",
        "CellRange",
        "CellOp",
        "ApplyOpsRequest",
        "ApplyOpsResponse",
    ] {
        if !schemas.contains_key(name) {
            problems.push(format!("schema {name} missing"));
        }
    }
    assert!(
        problems.is_empty(),
        "S2 contract violations:\n{}",
        problems.join("\n")
    );
}

fn schema<'a>(doc: &'a Value, name: &str) -> &'a Value {
    let s = &doc["components"]["schemas"][name];
    assert!(s.is_object(), "schema {name} missing");
    s
}

fn property_names(schema: &Value) -> Vec<String> {
    let mut names: Vec<String> = schema["properties"]
        .as_object()
        .map(|p| p.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

fn enum_values(schema: &Value) -> Vec<String> {
    schema["enum"]
        .as_array()
        .unwrap_or_else(|| panic!("not an enum: {schema}"))
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

#[test]
fn tab_kind_has_data_and_sheet() {
    let doc = doc();
    let kinds = enum_values(schema(&doc, "TabKind"));
    assert!(kinds.contains(&"data".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"sheet".to_string()), "{kinds:?}");
}

#[test]
fn column_meta_carries_calc_formula_and_error() {
    let doc = doc();
    let meta = schema(&doc, "SheetColumnMeta");
    let props = property_names(meta);
    for field in ["calc", "formula", "error"] {
        assert!(props.contains(&field.to_string()), "{field}: {props:?}");
    }
    // Always sent, so the generated TS types are `calc: boolean`, not `calc?: boolean`.
    let required: Vec<&str> = meta["required"]
        .as_array()
        .expect("SheetColumnMeta required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for field in ["calc", "formula", "error"] {
        assert!(
            required.contains(&field),
            "{field} must be required: {required:?}"
        );
    }
}

#[test]
fn error_cell_variant_has_an_optional_m() {
    let doc = doc();
    let variants = schema(&doc, "Cell")["oneOf"]
        .as_array()
        .expect("Cell oneOf")
        .clone();
    let e = variants
        .iter()
        .find(|v| v["properties"]["t"]["enum"][0] == "e")
        .expect("Cell has an e variant");
    assert!(e["properties"]["m"].is_object(), "e has no m: {e}");
    let required: Vec<&str> = e["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(!required.contains(&"m"), "m must be optional: {e}");
}

#[test]
fn filter_op_has_is_error() {
    let doc = doc();
    let ops = enum_values(schema(&doc, "SheetFilterOp"));
    assert!(ops.contains(&"is_error".to_string()), "{ops:?}");
}

#[test]
fn cell_range_is_r0_c0_r1_c1() {
    let doc = doc();
    assert_eq!(
        property_names(schema(&doc, "CellRange")),
        ["c0", "c1", "r0", "r1"]
    );
}

#[test]
fn cell_op_is_one_of_by_op_with_every_spec_variant() {
    let doc = doc();
    let op = schema(&doc, "CellOp");
    assert_eq!(op["discriminator"]["propertyName"], "op", "{op}");
    let mut tags: Vec<String> = op["oneOf"]
        .as_array()
        .expect("CellOp oneOf")
        .iter()
        .map(|v| {
            v["properties"]["op"]["enum"][0]
                .as_str()
                .unwrap_or_else(|| panic!("variant without op tag: {v}"))
                .to_string()
        })
        .collect();
    tags.sort();
    let mut expected = vec![
        "set",
        "set_range",
        "set_all",
        "copy",
        "move",
        "fill",
        "clear",
        "format",
        "insert_rows",
        "delete_rows",
        "insert_cols",
        "delete_cols",
        "resize",
        "freeze",
        "borders",
        "merge",
        "unmerge",
        "object_insert",
        "object_move",
        "object_order",
        "object_resize",
        "object_update",
        "object_delete",
        "comment_attach",
        "pivot_toggle",
        "extract",
        "extract_update",
        "extract_unlink",
        "extract_relink",
        "explode",
        "cond_insert",
        "cond_update",
        "cond_delete",
        "cond_move",
        "band_set",
        "band_delete",
        "tab_insert",
        "tab_duplicate",
        "tab_rename",
        "tab_move",
        "tab_delete",
        "tab_restore",
        "chart_own_sheet",
        "chart_move_back",
    ];
    expected.sort();
    assert_eq!(tags, expected);
}

#[test]
fn cells_declares_if_match_and_its_error_responses() {
    let doc = doc();
    let op = op(&doc, "post", &format!("{BASE}/{{id}}/tabs/{{tab}}/cells"));
    let params = op["parameters"]
        .as_array()
        .expect("POST cells declares parameters");
    let if_match = params
        .iter()
        .find(|p| p["name"] == "If-Match" && p["in"] == "header")
        .unwrap_or_else(|| panic!("POST cells has no If-Match header: {params:?}"));
    // A co-edit write has `base_rev` in its body instead.
    assert_eq!(if_match["required"], false, "{if_match}");
    assert!(if_match["description"].to_string().contains("`base_rev`"));
    let responses = &op["responses"];
    for (status, code) in [
        ("400", "invalid_op"),
        ("409", "version_conflict"),
        ("413", "sheet_too_large"),
        ("428", "precondition_required"),
    ] {
        let text = responses[status]["description"].as_str().unwrap_or("");
        assert!(
            text.contains(code),
            "POST cells {status} must name {code}: {responses}"
        );
    }
}

// ── S3 (spec 2026-12-23-r5-sheets-s3-design.md §7) ───────────────────────────

/// S3 sheets paths with the schema names their request/response must reach.
const S3_CONTRACT: &[(&str, &str, &[&str])] = &[
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/viz/run",
        &[
            "VizRunRequest",
            "SheetViz",
            "VizSource",
            "RangeSource",
            "VizRunResponse",
            "VizColumn",
            "VizWarning",
            "VizWarningCode",
        ],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/viz/drill",
        &["VizDrillRequest", "VizDrillResponse", "SheetTab"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/dashboards",
        &["WorkbookDashboards", "WorkbookDashboard"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
        &["OpenTabResponse", "VizSource"],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}",
        &["WorkbookDoc", "SheetTab", "SheetViz"],
    ),
];

#[test]
fn s3_routes_are_documented_with_their_schemas() {
    let doc = doc();
    let paths = doc["paths"].as_object().expect("paths object");
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    let mut problems = Vec::new();
    for (method, path, expected) in S3_CONTRACT {
        let Some(op) = paths.get(*path).and_then(|item| item.get(*method)) else {
            problems.push(format!("{method} {path}: missing from the document"));
            continue;
        };
        let reached = referenced_schemas(op, schemas);
        for name in *expected {
            if !reached.contains(*name) {
                problems.push(format!("{method} {path}: does not reference {name}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "S3 contract violations:\n{}",
        problems.join("\n")
    );
}

#[test]
fn tab_kind_has_pivot_and_chart() {
    let doc = doc();
    let mut kinds = enum_values(schema(&doc, "TabKind"));
    kinds.sort();
    assert_eq!(kinds, ["chart", "data", "pivot", "sheet"]);
}

#[test]
fn sheet_tab_has_an_optional_viz_and_open_tab_response_a_viz_source() {
    let doc = doc();
    let tab = schema(&doc, "SheetTab");
    assert!(property_names(tab).contains(&"viz".to_string()), "{tab}");
    let required = required_names(tab);
    assert!(!required.contains(&"viz".to_string()), "viz is optional");
    let open = schema(&doc, "OpenTabResponse");
    assert!(
        property_names(open).contains(&"viz_source".to_string()),
        "{open}"
    );
}

fn required_names(schema: &Value) -> Vec<String> {
    let mut names: Vec<String> = schema["required"]
        .as_array()
        .map(|r| {
            r.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn s3_schemas_carry_exactly_the_spec_fields() {
    let doc = doc();
    for (name, fields) in [
        ("SheetViz", &["filters", "params", "source", "viz_type"][..]),
        ("RangeSource", &["gone", "headers", "range", "tab"]),
        ("VizRunRequest", &["draft", "session"]),
        ("VizColumn", &["name", "type"]),
        ("VizWarning", &["code", "count", "field", "message"]),
        (
            "VizRunResponse",
            &[
                "columns",
                "data_as_of",
                "masked_fields",
                "rows",
                "truncated",
                "warnings",
            ],
        ),
        ("VizDrillRequest", &["at", "cell", "rev", "session"]),
        ("VizDrillResponse", &["tab"]),
        ("WorkbookDashboards", &["items"]),
        ("WorkbookDashboard", &["dashboard_id", "name", "tab_keys"]),
    ] {
        assert_eq!(property_names(schema(&doc, name)), fields, "{name}");
    }
    // Always sent: the generated TS types read `field: string | null`, not `field?: …`.
    assert_eq!(
        required_names(schema(&doc, "VizWarning")),
        ["code", "count", "field", "message"]
    );
    let mut codes = enum_values(schema(&doc, "VizWarningCode"));
    codes.sort();
    assert_eq!(codes, ["calc_errors", "masked", "too_many_rows"]);
    // `headers` defaults to true and `gone` to false, so a client may leave them out.
    assert_eq!(
        required_names(schema(&doc, "RangeSource")),
        ["range", "tab"]
    );
}

#[test]
fn viz_source_is_one_of_tab_pivot_range() {
    let doc = doc();
    let source = schema(&doc, "VizSource");
    let mut keys: Vec<String> = source["oneOf"]
        .as_array()
        .unwrap_or_else(|| panic!("VizSource oneOf: {source}"))
        .iter()
        .map(|v| {
            let props = property_names(v);
            assert_eq!(props.len(), 1, "one key per form: {v}");
            assert_eq!(required_names(v), props, "the key is required: {v}");
            props[0].clone()
        })
        .collect();
    keys.sort();
    assert_eq!(keys, ["pivot", "range", "tab"]);
}

#[test]
fn viz_run_declares_its_error_responses() {
    let doc = doc();
    let op = op(&doc, "post", &format!("{BASE}/{{id}}/tabs/{{tab}}/viz/run"));
    let responses = &op["responses"];
    for (status, code) in [
        ("400", "viz_field_missing"),
        ("400", "viz_aggregate_not_allowed"),
        ("400", "viz_source_missing"),
        ("400", "unsupported_engine"),
        ("403", "source_forbidden"),
        ("409", "pivot_unavailable"),
        ("422", "viz_too_heavy"),
        ("429", "too_many_runs"),
        ("503", "viz_timeout"),
        ("503", "sheets_not_enabled"),
    ] {
        let text = responses[status]["description"].as_str().unwrap_or("");
        assert!(
            text.contains(code),
            "POST viz/run {status} must name {code}: {responses}"
        );
    }
}

/// The merged document as committed (`egret-server`'s `committed_openapi_json_is_current`
/// keeps it in step): the dashboard side of S3 lives in `egret-bi`.
fn committed() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../openapi.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("openapi.json"))
        .expect("openapi.json parses")
}

#[test]
fn committed_document_carries_the_s3_dashboard_contract() {
    let doc = committed();
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas");
    let card = "/api/ws/{workspace}/dashboards/{id}/cards/sheet-chart";
    let op = doc["paths"][card]["post"].clone();
    assert!(op.is_object(), "{card} missing");
    let codes: Vec<&String> = op["responses"]
        .as_object()
        .expect("responses")
        .keys()
        .collect();
    assert!(
        codes.contains(&&"201".to_string()) && !codes.contains(&&"200".to_string()),
        "{card} answers 201 with the new card, not 200: {codes:?}"
    );
    let reached = referenced_schemas(&op, schemas);
    for name in ["SheetChartCardCreate", "DashboardCardDto"] {
        assert!(reached.contains(name), "{card} does not reference {name}");
    }
    assert_eq!(
        property_names(&schemas["SheetChartCardCreate"]),
        ["dashboard_tab_id", "tab_key", "workbook_id"]
    );
    assert_eq!(
        property_names(&schemas["SheetChartInfo"]),
        [
            "params",
            "tab_name",
            "viz_type",
            "workbook_id",
            "workbook_name"
        ]
    );
    let run = &schemas["ChartRunResponse"];
    assert!(
        property_names(run).contains(&"sheet_chart".to_string()),
        "{run}"
    );
    assert!(!required_names(run).contains(&"sheet_chart".to_string()));
    let data = &doc["paths"]["/api/ws/{workspace}/dashboards/{id}/cards/{card_id}/data"]["post"];
    let gone = data["responses"]["410"]["description"]
        .as_str()
        .unwrap_or("");
    assert!(gone.contains("sheet_chart_gone"), "card data 410: {data}");
    // The sheets fragment, merged: every S3 sheets path is in the committed file too.
    for (method, path, _) in S3_CONTRACT {
        assert!(
            doc["paths"][*path][*method].is_object(),
            "{method} {path} not in openapi.json"
        );
    }
}

// ── S4 (spec 2026-12-23-r5-sheets-s4-design.md §7) ───────────────────────────

/// S4 sheets paths with the schema names their request/response must reach.
const S4_CONTRACT: &[(&str, &str, &[&str])] = &[
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/refresh",
        &[
            "RefreshPolicy",
            "RefreshSchedule",
            "RefreshStatus",
            "RefreshMode",
        ],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}/refresh",
        &["RefreshPolicyUpdate", "RefreshPolicy", "Cadence", "Weekday"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/refresh/run",
        &["RefreshStatus", "RefreshTabStatus"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/export",
        &[
            "ExportRequest",
            "ExportFormat",
            "ExportScope",
            "CellRange",
            "ExportJob",
            "ExportState",
        ],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/exports/{job}",
        &["ExportJob"],
    ),
    ("delete", "/api/v1/ws/{ws}/sheets/{id}/exports/{job}", &[]),
    ("get", "/api/v1/ws/{ws}/sheets/{id}/exports/{job}/file", &[]),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/imports",
        &[
            "ImportPreview",
            "ImportColumn",
            "ImportColumnType",
            "ImportSheetInfo",
            "ImportWarning",
            "Cell",
        ],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/imports/{import}",
        &["ImportPreview"],
    ),
    (
        "delete",
        "/api/v1/ws/{ws}/sheets/{id}/imports/{import}",
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/imports/{import}/commit",
        &[
            "ImportCommit",
            "ImportCommitColumn",
            "ImportResult",
            "SheetTab",
        ],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/schedules",
        &["SheetSchedules", "SheetSchedule", "RefreshSchedule"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
        &[
            "OpenTabResponse",
            "StaleRef",
            "StaleKind",
            "TabWarning",
            "RefreshMode",
        ],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}",
        &["Workbook", "RefreshStatus"],
    ),
];

#[test]
fn s4_routes_are_documented_with_their_schemas() {
    let doc = doc();
    let paths = doc["paths"].as_object().expect("paths object");
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    let mut problems = Vec::new();
    for (method, path, expected) in S4_CONTRACT {
        let Some(op) = paths.get(*path).and_then(|item| item.get(*method)) else {
            problems.push(format!("{method} {path}: missing from the document"));
            continue;
        };
        let reached = referenced_schemas(op, schemas);
        for name in *expected {
            if !reached.contains(*name) {
                problems.push(format!("{method} {path}: does not reference {name}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "S4 contract violations:\n{}",
        problems.join("\n")
    );
}

#[test]
fn every_s4_schema_exists() {
    let doc = doc();
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas");
    let missing: Vec<&str> = [
        "RefreshMode",
        "RefreshSchedule",
        "Cadence",
        "Weekday",
        "RefreshPolicy",
        "RefreshPolicyUpdate",
        "RefreshStatus",
        "RefreshTabStatus",
        "StaleRef",
        "StaleKind",
        "TabWarning",
        "ExportFormat",
        "ExportScope",
        "ExportRequest",
        "ExportJob",
        "ExportState",
        "ImportColumnType",
        "ImportColumn",
        "ImportPreview",
        "ImportSheetInfo",
        "ImportWarning",
        "ImportCommit",
        "ImportCommitColumn",
        "ImportResult",
        "SheetSchedule",
        "SheetSchedules",
    ]
    .into_iter()
    .filter(|n| !schemas.contains_key(*n))
    .collect();
    assert!(missing.is_empty(), "missing S4 schemas: {missing:?}");
}

#[test]
fn open_tab_response_and_workbook_carry_the_s4_fields_always() {
    let doc = doc();
    let open = schema(&doc, "OpenTabResponse");
    let required = required_names(open);
    for field in ["stale", "warnings", "refresh_mode", "point_at"] {
        assert!(property_names(open).contains(&field.to_string()), "{open}");
        // Always sent, so the generated TS type reads `field: …`, never `field?: …`.
        assert!(
            required.contains(&field.to_string()),
            "{field} required: {open}"
        );
    }
    let workbook = schema(&doc, "Workbook");
    assert!(
        property_names(workbook).contains(&"refresh_status".to_string()),
        "{workbook}"
    );
    assert!(required_names(workbook).contains(&"refresh_status".to_string()));
}

#[test]
fn s4_schemas_carry_exactly_the_spec_fields() {
    let doc = doc();
    for (name, fields) in [
        (
            "RefreshSchedule",
            &["cadence", "hour", "minute", "timezone", "weekday"][..],
        ),
        (
            "RefreshPolicy",
            &[
                "can_edit_schedule",
                "enabled",
                "mode",
                "next_run_at",
                "owner_id",
                "point_at",
                "schedule",
                "status",
            ],
        ),
        ("RefreshPolicyUpdate", &["enabled", "mode", "schedule"]),
        ("RefreshStatus", &["at", "state", "tabs", "via"]),
        ("RefreshTabStatus", &["code", "key", "message"]),
        ("StaleRef", &["column", "index", "kind", "label", "tab"]),
        ("TabWarning", &["code", "message"]),
        (
            "ExportRequest",
            &["format", "scope", "selection", "session"],
        ),
        (
            "ExportJob",
            &[
                "bytes",
                "created_at",
                "error",
                "expires_at",
                "file_name",
                "format",
                "id",
                "rows_written",
                "state",
                "truncated",
                "warnings",
            ],
        ),
        (
            "ImportColumn",
            &["detected", "index", "mismatches", "name", "samples"],
        ),
        (
            "ImportPreview",
            &[
                "bytes",
                "cells",
                "columns",
                "date_order",
                "decimal_sep",
                "delimiter",
                "encoding",
                "expires_at",
                "format",
                "formats",
                "header",
                "id",
                "rows",
                "sheet",
                "sheets",
                "total_rows",
                "warnings",
            ],
        ),
        ("ImportSheetInfo", &["cols", "hidden", "name", "rows"]),
        ("ImportWarning", &["code", "column", "count", "message"]),
        (
            "ImportCommit",
            &[
                "columns",
                "date_order",
                "decimal_sep",
                "header",
                "keep_formats",
                "sheet",
                "tab_name",
            ],
        ),
        ("ImportFormats", &["merges", "rules", "styled_cells"]),
        ("ExportWarning", &["code", "count", "message"]),
        ("ImportCommitColumn", &["index", "name", "type"]),
        (
            "ImportResult",
            &["cells", "cols", "rows", "tab", "warnings"],
        ),
        (
            "SheetSchedule",
            &[
                "enabled",
                "next_run_at",
                "owner_id",
                "owner_name",
                "schedule",
                "status",
                "workbook_id",
                "workbook_name",
            ],
        ),
        ("SheetSchedules", &["items"]),
    ] {
        assert_eq!(property_names(schema(&doc, name)), fields, "{name}");
    }
    // Nullable but always sent: the TS type is `x: T | null`, not `x?: T`.
    for (name, fields) in [
        ("StaleRef", &["column", "index", "kind", "label", "tab"][..]),
        ("ImportWarning", &["code", "column", "count", "message"]),
        (
            "RefreshSchedule",
            &["cadence", "hour", "minute", "timezone", "weekday"],
        ),
    ] {
        assert_eq!(required_names(schema(&doc, name)), fields, "{name}");
    }
    let job = required_names(schema(&doc, "ExportJob"));
    assert!(job.contains(&"error".to_string()) && job.contains(&"bytes".to_string()));
    // G7b: added later, so a client from before them still fits.
    for (name, field) in [
        ("ExportJob", "warnings"),
        ("ImportPreview", "formats"),
        ("ImportCommit", "keep_formats"),
    ] {
        let required = required_names(schema(&doc, name));
        assert!(!required.contains(&field.to_string()), "{name}.{field}");
    }
}

#[test]
fn s4_enums_carry_exactly_the_spec_values() {
    let doc = doc();
    for (name, values) in [
        ("RefreshMode", &["manual", "on_open", "scheduled"][..]),
        ("Cadence", &["daily", "hourly", "weekly"]),
        (
            "Weekday",
            &["fri", "mon", "sat", "sun", "thu", "tue", "wed"],
        ),
        (
            "StaleKind",
            &[
                "chart_field",
                "column",
                "filter",
                "frozen",
                "pivot_field",
                "sort",
            ],
        ),
        ("ExportFormat", &["csv", "xlsx"]),
        ("ExportScope", &["selection", "tab"]),
        (
            "ExportState",
            &[
                "cancelled",
                "done",
                "expired",
                "failed",
                "queued",
                "running",
            ],
        ),
        (
            "ImportColumnType",
            &["boolean", "date", "datetime", "number", "percent", "text"],
        ),
    ] {
        let mut got = enum_values(schema(&doc, name));
        got.sort();
        assert_eq!(got, values, "{name}");
    }
}

fn responses_of(doc: &Value, method: &str, path: &str) -> Value {
    op(doc, method, &format!("{BASE}{path}"))["responses"].clone()
}

#[test]
fn s4_routes_declare_their_statuses() {
    let doc = doc();
    for (method, path, statuses) in [
        ("put", "/{id}/refresh", &["200", "400", "403"][..]),
        ("post", "/{id}/refresh/run", &["200", "409"]),
        ("post", "/{id}/tabs/{tab}/export", &["202", "403", "429"]),
        ("get", "/{id}/exports/{job}/file", &["200", "410"]),
        ("delete", "/{id}/exports/{job}", &["204"]),
        ("post", "/{id}/imports", &["201", "413", "415"]),
        ("get", "/{id}/imports/{import}", &["200", "410"]),
        (
            "post",
            "/{id}/imports/{import}/commit",
            &["200", "400", "410"],
        ),
        ("delete", "/{id}/imports/{import}", &["204"]),
        ("get", "/schedules", &["200", "403"]),
    ] {
        let responses = responses_of(&doc, method, path);
        for status in statuses {
            assert!(
                responses[*status].is_object(),
                "{method} {path} must declare {status}: {responses}"
            );
        }
        // B6 built the import routes and B9 the export routes: they no longer declare the stub's 501.
        let built = path.contains("/imports") || path.contains("/export");
        assert_eq!(
            responses["501"].is_object(),
            !built,
            "{method} {path}: 501 not_implemented only while a stub"
        );
    }
    // The spec's error codes are named where a client can find them.
    for (method, path, status, code) in [
        ("put", "/{id}/refresh", "403", "not_owner"),
        ("put", "/{id}/refresh", "403", "schedules_blocked"),
        ("post", "/{id}/refresh/run", "409", "refresh_running"),
        ("post", "/{id}/tabs/{tab}/export", "403", "export_forbidden"),
        ("post", "/{id}/tabs/{tab}/export", "429", "too_many_exports"),
        ("get", "/{id}/exports/{job}/file", "410", "export_gone"),
        ("post", "/{id}/imports", "413", "import_too_large"),
        ("post", "/{id}/imports", "415", "import_format"),
        (
            "post",
            "/{id}/imports/{import}/commit",
            "400",
            "import_too_many_cells",
        ),
        (
            "post",
            "/{id}/imports/{import}/commit",
            "410",
            "import_expired",
        ),
    ] {
        let responses = responses_of(&doc, method, path);
        let text = responses[status]["description"].as_str().unwrap_or("");
        assert!(
            text.contains(code),
            "{method} {path} {status} must name {code}: {responses}"
        );
    }
}

#[test]
fn import_upload_is_multipart_and_export_file_names_both_content_types() {
    let doc = doc();
    let upload = op(&doc, "post", &format!("{BASE}/{{id}}/imports"));
    assert!(
        upload["requestBody"]["content"]["multipart/form-data"].is_object(),
        "{upload}"
    );
    let file = responses_of(&doc, "get", "/{id}/exports/{job}/file");
    let content = &file["200"]["content"];
    for ty in [
        "text/csv",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ] {
        assert!(content[ty].is_object(), "file 200 must offer {ty}: {file}");
    }
}

#[test]
fn committed_document_carries_the_s4_contract() {
    let doc = committed();
    for (method, path, _) in S4_CONTRACT {
        assert!(
            doc["paths"][*path][*method].is_object(),
            "{method} {path} not in openapi.json"
        );
    }
    let card = &doc["components"]["schemas"]["RenderCard"];
    assert!(
        property_names(card).contains(&"sheet_chart".to_string()),
        "RenderCard.sheet_chart missing: {card}"
    );
}

/// S4 §7.2/§7.5: `GET/PUT /settings` gains `import_max_mb`, `export_max_rows` and
/// `refresh_schedules`. Required on the response; optional, non-nullable and bounded on the
/// update.
#[test]
fn sheets_settings_carry_the_s4_admin_settings() {
    let doc = doc();
    let schemas = &doc["components"]["schemas"];
    let response = &schemas["SheetsSettingsResponse"];
    for field in ["import_max_mb", "export_max_rows", "refresh_schedules"] {
        assert!(
            response["required"]
                .as_array()
                .is_some_and(|r| r.contains(&json!(field))),
            "SheetsSettingsResponse.{field} required: {response}"
        );
        assert!(
            response["properties"][field].is_object(),
            "SheetsSettingsResponse.{field} missing: {response}"
        );
    }
    let update = &schemas["SheetsSettingsUpdate"];
    for (field, max) in [("import_max_mb", 100), ("export_max_rows", 1_000_000)] {
        let prop = &update["properties"][field];
        assert_eq!(prop["type"], json!("integer"), "{field}: {prop}");
        assert_eq!(prop["minimum"], json!(1), "{field} minimum 1: {prop}");
        assert_eq!(prop["maximum"], json!(max), "{field} maximum {max}: {prop}");
        assert!(prop.get("nullable").is_none(), "{field}: {prop}");
    }
    let sched = &update["properties"]["refresh_schedules"];
    assert!(
        sched.is_object(),
        "SheetsSettingsUpdate.refresh_schedules missing: {update}"
    );
    assert!(
        sched.get("nullable").is_none(),
        "refresh_schedules: {sched}"
    );
    let mode = &schemas["RefreshSchedulesMode"];
    assert_eq!(mode["enum"], json!(["allow", "block"]), "{mode}");
    assert!(update.get("required").is_none(), "partial update: {update}");
}

// ── S5 (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §9) ─────────────

/// Every S5 path and method of §9.1, the schemas it must reach, and the §9.4 codes its
/// responses must name.
const S5_CONTRACT: &[(&str, &str, &[&str], &[&str])] = &[
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/edit",
        &["EditState"],
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/start",
        &["EditClient", "EditGrant", "EditState"],
        &["edit_locked"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/renew",
        &["EditHold", "EditState"],
        &["edit_lost"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/release",
        &["EditHold"],
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/take-over",
        &["EditClient", "EditState", "EditHandover"],
        &["take_over_forbidden"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/move-here",
        &["EditClient", "EditState"],
        &["edit_locked"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/requests",
        &["EditClient", "EditRequest"],
        &["too_many_requests"],
    ),
    (
        "delete",
        "/api/v1/ws/{ws}/sheets/{id}/edit/requests/{request}",
        &[],
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/edit/requests/{request}/answer",
        &["EditAnswer", "EditState"],
        &["request_closed"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/stream",
        &[],
        &["too_many_streams"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/comments",
        &["CommentPage", "CommentThread", "ThreadPlace"],
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/comments",
        &["CreateThread", "CommentAnchor", "CommentThread"],
        &[
            "place_moved",
            "comment_forbidden",
            "comment_limit",
            "comment_rate",
            "mention_no_access",
            "row_not_found",
            "row_key_missing",
            "row_key_not_unique",
        ],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}",
        &["CommentThread"],
        &["comment_gone"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/replies",
        &["CommentText", "Comment"],
        &[
            "comment_gone",
            "comment_forbidden",
            "comment_limit",
            "comment_rate",
            "mention_no_access",
        ],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/replies/{comment}",
        &["CommentText", "Comment"],
        &["comment_gone", "mention_no_access"],
    ),
    (
        "delete",
        "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/replies/{comment}",
        &[],
        &["comment_gone"],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}/comments/{thread}/resolved",
        &["ThreadResolved", "CommentThread"],
        &["comment_gone"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/comments/rows",
        &["CommentPage", "ThreadKey"],
        &["row_key_missing", "session_forbidden"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/tables/{object}/row-key",
        &["RowKey"],
        &[],
    ),
    (
        "put",
        "/api/v1/ws/{ws}/sheets/{id}/tables/{object}/row-key",
        &["RowKey"],
        &["row_key_not_unique"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/{id}/mention-candidates",
        &["MentionCandidates"],
        &["comment_forbidden"],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/{id}/mention-candidates",
        &[
            "MentionCandidatesRequest",
            "CommentAnchor",
            "MentionCandidates",
        ],
        &["comment_forbidden", "row_not_found", "comment_gone"],
    ),
    (
        "get",
        "/api/v1/ws/{ws}/sheets/mentions",
        &["MentionPage", "Mention"],
        &[],
    ),
    (
        "post",
        "/api/v1/ws/{ws}/sheets/mentions/read",
        &["MarkMentionsRead"],
        &[],
    ),
];

#[test]
fn s5_routes_are_documented_with_schemas_codes_and_501() {
    assert_eq!(
        S5_CONTRACT.len(),
        24,
        "precondition: §9.1 has 23 operations, and B8 added the candidates of a row"
    );
    let doc = doc();
    let paths = doc["paths"].as_object().expect("paths object");
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");
    let mut problems = Vec::new();
    for (method, path, expected, codes) in S5_CONTRACT {
        let Some(op) = paths.get(*path).and_then(|item| item.get(*method)) else {
            problems.push(format!("{method} {path}: missing from the document"));
            continue;
        };
        let reached = referenced_schemas(op, schemas);
        for name in *expected {
            if !reached.contains(*name) {
                problems.push(format!("{method} {path}: does not reference {name}"));
            }
        }
        let responses = op["responses"].to_string();
        // `not_implemented` is only promised while the route is still a stub
        // (it documents a 501); an implemented route drops that response.
        let stub = op["responses"].get("501").is_some();
        let always = if stub {
            vec!["not_implemented", "sheets_not_enabled"]
        } else {
            vec!["sheets_not_enabled"]
        };
        for code in codes.iter().copied().chain(always) {
            if !responses.contains(&format!("`{code}`")) {
                problems.push(format!("{method} {path}: no response names `{code}`"));
            }
        }
        if op["responses"].get("401").is_none() {
            problems.push(format!("{method} {path}: no 401"));
        }
    }
    assert!(
        problems.is_empty(),
        "S5 contract violations:\n{}",
        problems.join("\n")
    );
}

#[test]
fn s5_stream_is_an_event_stream_and_query_params_are_declared() {
    let doc = doc();
    let stream = op(&doc, "get", &format!("{BASE}/{{id}}/stream"));
    assert!(
        stream["responses"]["200"]["content"]
            .get("text/event-stream")
            .is_some(),
        "{stream}"
    );
    for (method, path, names) in [
        ("get", format!("{BASE}/{{id}}/edit"), &["client"][..]),
        ("get", format!("{BASE}/{{id}}/stream"), &["client"][..]),
        (
            "get",
            format!("{BASE}/{{id}}/comments"),
            &["status", "tab", "cursor"][..],
        ),
        (
            "get",
            format!("{BASE}/{{id}}/comments/rows"),
            &["object", "session", "cursor"][..],
        ),
        (
            "get",
            format!("{BASE}/{{id}}/mention-candidates"),
            &["q"][..],
        ),
        ("get", format!("{BASE}/mentions"), &["unread", "cursor"][..]),
    ] {
        let o = op(&doc, method, &path);
        let declared: Vec<&str> = o["parameters"]
            .as_array()
            .map(|ps| {
                ps.iter()
                    .filter(|p| p["in"] == "query")
                    .filter_map(|p| p["name"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        for name in names {
            assert!(
                declared.contains(name),
                "{path}: no ?{name}= in {declared:?}"
            );
        }
    }
    let status = op(&doc, "get", &format!("{BASE}/{{id}}/comments"));
    let p = status["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "status")
        .unwrap()
        .to_string();
    for v in ["open", "resolved", "all"] {
        assert!(p.contains(&format!("\"{v}\"")), "{p}");
    }
}

/// §4.5/§9.1: the guarded writes take the two optional lease headers and name the lease
/// conflicts; version restore also takes an optional `If-Match`.
#[test]
fn s5_guarded_writes_declare_the_lease_headers() {
    let doc = doc();
    for (method, path) in [
        ("put", format!("{BASE}/{{id}}")),
        ("post", format!("{BASE}/{{id}}/tabs/{{tab}}/cells")),
        ("post", format!("{BASE}/{{id}}/versions/{{v}}/restore")),
        ("post", format!("{BASE}/{{id}}/imports/{{import}}/commit")),
    ] {
        let o = op(&doc, method, &path);
        let params = o["parameters"].as_array().expect("parameters");
        for name in ["X-Egret-Sheet-Lease", "X-Egret-Sheet-Write"] {
            let h = params
                .iter()
                .find(|p| p["name"] == name && p["in"] == "header")
                .unwrap_or_else(|| panic!("{method} {path}: no {name} header"));
            assert_ne!(h["required"], json!(true), "{name} is optional: {h}");
            assert_eq!(h["schema"]["format"], json!("uuid"), "{name}: {h}");
        }
        let conflict = o["responses"]["409"]["description"].as_str().unwrap_or("");
        for code in ["edit_locked", "edit_lost"] {
            assert!(
                conflict.contains(code),
                "{method} {path} 409 must name {code}"
            );
        }
    }
    let restore = op(
        &doc,
        "post",
        &format!("{BASE}/{{id}}/versions/{{v}}/restore"),
    );
    let if_match = restore["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "If-Match" && p["in"] == "header")
        .expect("restore declares If-Match");
    assert_ne!(if_match["required"], json!(true), "{if_match}");
}
