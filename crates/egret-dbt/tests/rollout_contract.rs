//! The API contract of Airflow deployments, DAG checks and tries, read from the committed
//! `openapi.json` that the frontend client is generated from.

use serde_json::Value;

const P: &str = "/api/ws/{workspace}/dbt/projects/{id}";

fn doc() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../openapi.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("openapi.json")).expect("json")
}

/// (method, path, operation id, statuses, error codes)
type Route = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const READ: &[&str] = &["200", "401", "403", "404", "500"];

const ROUTES: &[Route] = &[
    (
        "get",
        "/releases/{release}/rollout",
        "dbt_get_rollout",
        READ,
        &[],
    ),
    (
        "post",
        "/dag-checks",
        "dbt_create_dag_check",
        &["202", "400", "401", "403", "404", "422", "500"],
        &[
            "branch_not_on_remote",
            "git_clone_failed",
            "airflow_not_ready",
        ],
    ),
    ("get", "/dag-checks/{check}", "dbt_get_dag_check", READ, &[]),
    (
        "get",
        "/environments/{env}/try-options",
        "dbt_get_try_options",
        READ,
        &[],
    ),
    (
        "post",
        "/environments/{env}/tries",
        "dbt_create_try",
        &[
            "202", "400", "401", "403", "404", "409", "422", "423", "500",
        ],
        &[
            "deploy_not_allowed_in_env",
            "airflow_try_running",
            "airflow_deploy_open",
            "airflow_dag_busy",
            "airflow_needs_approval",
            "freeze_window",
            "airflow_not_ready",
            "airflow_check_not_passed",
            "airflow_dag_unknown",
            "airflow_production_try",
        ],
    ),
    (
        "get",
        "/tries",
        "dbt_list_tries",
        &["200", "400", "401", "403", "404", "500"],
        &[],
    ),
    ("get", "/tries/{try}", "dbt_get_try", READ, &[]),
    (
        "post",
        "/tries/{try}/stop",
        "dbt_stop_try",
        &["202", "401", "403", "404", "500"],
        &["deploy_not_allowed_in_env"],
    ),
];

fn assert_codes(op: &Value, what: &str, codes: &[&str]) {
    let text: String = ["403", "409", "422", "423"]
        .iter()
        .filter_map(|s| op["responses"][*s]["description"].as_str())
        .collect();
    for code in codes {
        assert!(text.contains(code), "{what} does not name {code}");
    }
}

#[test]
fn every_route_declares_its_statuses_and_error_codes() {
    let doc = doc();
    for (method, path, operation, statuses, codes) in ROUTES {
        let what = format!("{method} {path}");
        let op = &doc["paths"][format!("{P}{path}")][*method];
        assert!(op.is_object(), "{what} is not declared");
        assert_eq!(op["operationId"], *operation, "{what}");
        let responses = op["responses"].as_object().expect("responses");
        let mut got: Vec<&str> = responses.keys().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(got, *statuses, "{what}");
        assert_codes(op, &what, codes);
    }
}

#[test]
fn the_routes_that_changed_name_their_new_codes() {
    let doc = doc();
    for (method, path, codes) in [
        (
            "put",
            format!("{P}/environments/{{env}}/wap"),
            &["airflow_environment_mapped"][..],
        ),
        (
            "put",
            "/api/ws/{workspace}/airflow/environments/{env}".to_string(),
            &["airflow_safe_publish", "airflow_pointer_held"],
        ),
        (
            "delete",
            "/api/control-plane/airflow/instances/{id}".to_string(),
            &["airflow_pointer_held"],
        ),
    ] {
        let op = &doc["paths"][&path][method];
        assert_codes(op, &path, codes);
    }
    let gate = &doc["paths"][format!("{P}/releases/{{release}}/deploy-gate")]["get"];
    let description = gate["description"].as_str().unwrap_or_default();
    for id in [
        "airflow_ready",
        "dags_load",
        "dag_ids_free",
        "removed_dag_running",
    ] {
        assert!(
            description.contains(id),
            "the deploy gate does not name {id}"
        );
    }
}

fn schema<'a>(doc: &'a Value, name: &str) -> &'a Value {
    let s = &doc["components"]["schemas"][name];
    assert!(s.is_object(), "schema {name}");
    s
}

fn strings(v: &Value) -> Vec<&str> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

#[test]
fn every_enum_is_the_list_of_the_plan() {
    let doc = doc();
    for (name, values) in [
        ("DbtDagCheckState", "queued running passed failed errored"),
        (
            "DbtDagCheckReason",
            "archive_failed archive_too_large check_timeout check_unavailable result_too_large",
        ),
        (
            "DbtDagCheckErrorCode",
            "import_error serialization_error file_timeout duplicate_dag_id bad_schedule \
             versioning_off rerun_on_latest executor_config",
        ),
        (
            "DbtDagCheckWarningCode",
            "no_owner needs_connection needs_variable deferrable_warehouse",
        ),
        ("DbtDagTaskKind", "dbt sensor mail other"),
        (
            "DbtRolloutStepName",
            "checking pointing confirming starting returning",
        ),
        ("DbtRolloutStepState", "running done failed"),
        (
            "DbtRolloutFailureCode",
            "dags_do_not_load dag_id_taken archive_failed archive_too_large not_confirmed \
             airflow_unreachable",
        ),
        ("DbtRolloutDagChange", "new changed none removed"),
        (
            "DbtRolloutDagState",
            "not_deployed waiting loaded failed unknown",
        ),
        ("DbtTryState", "loading running returning done"),
        (
            "DbtTryOutcome",
            "passed run_failed not_loaded stopped time_limit error",
        ),
        (
            "DbtTryReason",
            "dags_do_not_load not_confirmed airflow_unreachable",
        ),
        ("DbtTryLineName", "checking loading running returning"),
        ("DbtTryLineState", "pending running done failed skipped"),
        (
            "DbtTryTaskState",
            "not_started queued running success failed skipped retrying upstream_failed",
        ),
    ] {
        assert_eq!(
            strings(&schema(&doc, name)["enum"]),
            values.split_whitespace().collect::<Vec<_>>(),
            "{name}"
        );
    }
    let airflow = strings(&schema(&doc, "AirflowErrorCode")["enum"]);
    for code in ["airflow_safe_publish", "airflow_pointer_held"] {
        assert!(airflow.contains(&code), "{code}");
    }
    // The two phase lists of a deployment do not grow.
    assert_eq!(
        strings(&schema(&doc, "DbtDeploymentPhase")["enum"]),
        ["granting", "writing", "auditing", "publishing", "gc"]
    );
}

/// The properties of a schema, through the `allOf` of a flattened struct.
fn properties(doc: &Value, schema: &Value, names: &mut Vec<String>, required: &mut Vec<String>) {
    if let Some(r) = schema["$ref"].as_str() {
        let name = r.rsplit('/').next().expect("ref");
        properties(doc, &doc["components"]["schemas"][name], names, required);
    }
    for part in schema["allOf"].as_array().into_iter().flatten() {
        properties(doc, part, names, required);
    }
    if let Some(p) = schema["properties"].as_object() {
        names.extend(p.keys().cloned());
    }
    required.extend(strings(&schema["required"]).into_iter().map(String::from));
}

fn sorted(fields: &str) -> Vec<String> {
    let mut v: Vec<String> = fields.split_whitespace().map(String::from).collect();
    v.sort();
    v
}

/// (schema, required fields, fields that may be absent or null)
const SHAPES: &[(&str, &str, &str)] = &[
    ("DbtReleaseRef", "id label", ""),
    ("DbtTryRef", "id dag_id commit since", "started_by"),
    (
        "DbtRollout",
        "release_id environments dags",
        "release_created_by previous_release dag_check",
    ),
    ("DbtRolloutCheck", "id state", "seconds"),
    (
        "DbtRolloutEnvironment",
        "environment_id environment_name deployment_type airflow",
        "release_now confirmed deployment try",
    ),
    ("DbtRolloutDag", "dag_id environments", "change"),
    ("DbtRolloutDagEnvironment", "environment_id state", ""),
    (
        "DbtRolloutStep",
        "step state started_at done total waiting_for",
        "finished_at code",
    ),
    ("DbtRolloutFailure", "code message", ""),
    (
        "DbtDagCheck",
        "id commit state created_at errors warnings dags truncated",
        "reason finished_at seconds log_tail",
    ),
    ("DbtDagCheckError", "code file message", "line dag_id"),
    ("DbtDagCheckWarning", "code file message", "line dag_id"),
    (
        "DbtDagCheckDag",
        "dag_id file digest tasks",
        "schedule owner",
    ),
    ("DbtDagCheckTask", "task_id operator kind", "group"),
    (
        "DbtTryOptions",
        "allowed environment_name scheduled_jobs active_runs",
        "refusal release_now",
    ),
    ("DbtTryRefusal", "code message", "details"),
    ("DbtCreateTryRequest", "dag_check_id dag_id branch", ""),
    ("DbtCreateDagCheckRequest", "", "branch commit"),
    (
        "DbtTry",
        "id environment_id environment_name branch commit dag_id state created_at \
         waiting_for_instance lines tasks restored viewer_can",
        "outcome reason started_by stopped_by finished_at release_before confirm_until run_until",
    ),
    (
        "DbtTryLine",
        "line state done total",
        "started_at finished_at code",
    ),
    (
        "DbtTryTask",
        "task_id state",
        "started_at finished_at try_number",
    ),
    ("DbtTryViewerCan", "stop", ""),
    ("DbtTryList", "items", ""),
];

#[test]
fn every_shape_has_its_fields_and_the_required_ones() {
    let doc = doc();
    for (name, must, may) in SHAPES {
        let (mut names, mut required) = (Vec::new(), Vec::new());
        properties(&doc, schema(&doc, name), &mut names, &mut required);
        names.sort();
        required.sort();
        assert_eq!(names, sorted(&format!("{must} {may}")), "{name}");
        assert_eq!(required, sorted(must), "{name} required");
    }
}

/// Added to answers the screens already read: none of them is required.
#[test]
fn the_new_fields_of_old_answers_are_optional() {
    let doc = doc();
    for (name, fields) in [
        (
            "DbtDeploymentDetailDto",
            "steps confirm_until confirm_seconds waits_for_try failure",
        ),
        ("DbtCiCheckDto", "dag_check_id"),
        ("DbtProjectDto", "dags_folder try_environment_id"),
        ("DbtUpdateProjectRequest", "dags_folder"),
    ] {
        let (mut names, mut required) = (Vec::new(), Vec::new());
        properties(&doc, schema(&doc, name), &mut names, &mut required);
        for field in fields.split_whitespace() {
            assert!(names.iter().any(|n| n == field), "{name}.{field}");
            assert!(!required.iter().any(|n| n == field), "{name}.{field}");
        }
    }
}

#[test]
fn no_route_of_the_plan_answers_501() {
    let doc = doc();
    for (method, path, ..) in ROUTES {
        assert!(doc["paths"][format!("{P}{path}")][*method]["responses"]["501"].is_null());
    }
}
