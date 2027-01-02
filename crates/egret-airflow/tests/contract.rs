//! The API contract of Egret-managed Airflow (design §8), read from the committed
//! `openapi.json` that the frontend client is generated from.

use serde_json::Value;

const CP: &str = "/api/control-plane/airflow";
const WS: &str = "/api/ws/{workspace}/airflow";

fn doc() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../openapi.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("openapi.json")).expect("json")
}

/// (method, path, statuses, error codes)
fn contract() -> Vec<(&'static str, String, Vec<&'static str>, Vec<&'static str>)> {
    const NC: &str = "airflow_not_configured";
    let by_id = |suffix: &str| format!("{CP}/instances/{{id}}{suffix}");
    let mut routes = vec![
        (
            "get",
            format!("{CP}/instances"),
            vec!["200", "401", "403"],
            vec![],
        ),
        (
            "get",
            format!("{CP}/options"),
            vec!["200", "401", "403"],
            vec![],
        ),
        (
            "post",
            format!("{CP}/instances"),
            vec!["202", "400", "401", "403", "404", "409", "422"],
            vec![
                "airflow_tier_exists",
                "airflow_name_in_use",
                "airflow_namespace_in_use",
                "airflow_namespace_not_listed",
                NC,
            ],
        ),
        ("get", by_id(""), vec!["200", "401", "403", "404"], vec![]),
        (
            "delete",
            by_id(""),
            vec!["202", "400", "401", "403", "404", "409", "422"],
            vec!["airflow_busy", "airflow_pointer_held", NC],
        ),
        (
            "post",
            format!("{CP}/keys/rotate"),
            vec!["202", "401", "403", "422"],
            vec![NC],
        ),
        (
            "get",
            WS.to_string(),
            vec!["200", "401", "403", "404"],
            vec![],
        ),
        (
            "put",
            format!("{WS}/environments/{{env}}"),
            vec!["202", "400", "401", "403", "404", "409", "422"],
            vec![
                "airflow_busy",
                "airflow_environment_mapped",
                "airflow_tier_mismatch",
                "airflow_safe_publish",
                "airflow_pointer_held",
                NC,
            ],
        ),
    ];
    for action in ["/stop", "/start", "/check"] {
        routes.push((
            "post",
            by_id(action),
            vec!["202", "401", "403", "404", "409", "422"],
            vec!["airflow_busy", NC],
        ));
    }
    routes
}

#[test]
fn every_route_declares_its_statuses_and_error_codes() {
    let doc = doc();
    for (method, path, statuses, codes) in contract() {
        let op = &doc["paths"][&path][method];
        assert!(op.is_object(), "{method} {path} is not declared");
        let responses = op["responses"].as_object().expect("responses");
        let mut got: Vec<&str> = responses.keys().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(got, statuses, "{method} {path}");
        let text: String = ["409", "422"]
            .iter()
            .filter_map(|s| responses.get(*s))
            .filter_map(|r| r["description"].as_str())
            .collect();
        for code in codes {
            assert!(text.contains(code), "{method} {path} does not name {code}");
        }
    }
}

#[test]
fn no_airflow_route_is_undeclared_or_answers_501() {
    let doc = doc();
    let mut declared = 0;
    for (path, item) in doc["paths"].as_object().expect("paths") {
        if !(path.starts_with(CP) || path.starts_with(WS)) {
            continue;
        }
        for (method, op) in item.as_object().expect("path item") {
            declared += 1;
            assert!(op["responses"]["501"].is_null(), "{method} {path}");
        }
    }
    assert_eq!(declared, contract().len());
}

#[test]
fn codes_and_reasons_are_the_design_lists() {
    let doc = doc();
    let values = |name: &str| -> Vec<String> {
        doc["components"]["schemas"][name]["enum"]
            .as_array()
            .unwrap_or_else(|| panic!("schema {name}"))
            .iter()
            .map(|v| v.as_str().expect("string").to_string())
            .collect()
    };
    assert_eq!(
        values("AirflowErrorCode"),
        [
            "airflow_tier_exists",
            "airflow_name_in_use",
            "airflow_namespace_in_use",
            "airflow_environment_mapped",
            "airflow_instance_exists",
            "airflow_busy",
            "airflow_not_configured",
            "airflow_namespace_not_listed",
            "airflow_tier_mismatch",
            "airflow_safe_publish",
            "airflow_pointer_held",
        ]
    );
    assert_eq!(
        values("AirflowReason"),
        [
            "namespace",
            "admission_policy",
            "network_policy",
            "database_access",
            "database_unreachable",
            "keys",
            "log_store",
            "image",
            "migration",
            "quota",
        ]
    );
    assert_eq!(
        values("AirflowCheckState"),
        ["passed", "failed", "not_checked"]
    );
}

fn schema<'a>(doc: &'a Value, name: &str) -> &'a Value {
    let s = &doc["components"]["schemas"][name];
    assert!(s.is_object(), "schema {name}");
    s
}

fn assert_properties(doc: &Value, name: &str, fields: &[&str]) {
    for field in fields {
        assert!(
            schema(doc, name)["properties"][field].is_object(),
            "{name}.{field}"
        );
    }
}

fn required(doc: &Value, name: &str) -> Vec<String> {
    schema(doc, name)["required"]
        .as_array()
        .map(|r| {
            r.iter()
                .map(|v| v.as_str().expect("name").to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Design §8, "Added after the screens were built".
#[test]
fn the_detail_and_the_workspace_view_carry_what_the_screens_need() {
    let doc = doc();
    assert_properties(
        &doc,
        "AirflowInstanceDetail",
        &["running_task_pods", "namespace_gone"],
    );
    assert!(required(&doc, "AirflowInstanceDetail").contains(&"namespace_gone".to_string()));
    assert_properties(&doc, "AirflowComponent", &["replicas", "ready_replicas"]);
    assert_properties(
        &doc,
        "AirflowWorkspaceInstanceList",
        &["enabled", "environments"],
    );
    for field in ["enabled", "environments", "instances"] {
        assert!(required(&doc, "AirflowWorkspaceInstanceList").contains(&field.to_string()));
    }
    assert_properties(
        &doc,
        "AirflowWorkspaceEnvironment",
        &[
            "environment_id",
            "environment_name",
            "deployment_type",
            "project_id",
            "project_name",
            "instance_id",
        ],
    );
    assert_eq!(
        schema(&doc, "AirflowDeploymentType")["enum"],
        serde_json::json!(["staging", "production"])
    );
}

#[test]
fn a_delete_needs_the_typed_name_only_with_the_data() {
    let doc = doc();
    assert_properties(&doc, "AirflowDeleteInstance", &["confirm_name"]);
    assert!(!required(&doc, "AirflowDeleteInstance").contains(&"confirm_name".to_string()));
}
