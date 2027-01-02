//! Managed Airflow, chart to backend: the chart is rendered with `helm template` and the config
//! loader is started with exactly the `EGRET_AIRFLOW__*` variables the backend container gets.
//! Without helm these tests fail, unless `EGRET_ALLOW_HELM_SKIP` is set (as in
//! `helm_opa_listener.rs`).

use std::collections::BTreeMap;

use egret_config::{AirflowConfig, Config};
use serde::Deserialize;
use serde_norway::Value;

const ADMIN_URL: &str = "postgres://admin:p,w}d\"x@db:5432/postgres";

const ON: &str = r#"
airflow:
  enabled: true
  iKnowThisIsNotReleased: true
  namespaces: [af-a, "true"]
  image: registry.example/egret-airflow:1
  database:
    egress: [{ cidr: 203.0.113.10/32, port: 5432 }]
  logs:
    egress: [{ namespace: store, podSelector: { app: rustfs, app.kubernetes.io/name: "a \"b\" <c>" }, port: "9000" }]
  kubernetesApi: [{ address: 172.18.0.2, port: 6443 }]
  clusterCidrs: [10.244.0.0/16]
  maxTaskPods: 7
"#;

/// `helm template` of the chart with `ON` and `sets`; `None` when the run is skipped.
fn render(values: &str, sets: &[&str]) -> Option<Vec<Value>> {
    let chart = format!("{}/../../deploy/helm/egret", env!("CARGO_MANIFEST_DIR"));
    let file = std::env::temp_dir().join(format!(
        "egret-helm-airflow-{}-{:?}.yaml",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(&file, values).expect("write values");
    let out = std::process::Command::new("helm")
        .args(["template", "egret", &chart, "-n", "egret"])
        .args(["--set", "deps.postgres.password=render-only", "-f"])
        .arg(&file)
        .args(sets)
        .output();
    std::fs::remove_file(&file).expect("remove values");
    let out = match out {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            assert!(
                std::env::var_os("EGRET_ALLOW_HELM_SKIP").is_some(),
                "helm is not installed; install it or set EGRET_ALLOW_HELM_SKIP=1"
            );
            eprintln!("helm not installed: render test skipped");
            return None;
        }
        Err(e) => panic!("could not run helm: {e}"),
    };
    assert!(
        out.status.success(),
        "helm template failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf8");
    Some(
        serde_norway::Deserializer::from_str(&text)
            .map(|doc| Value::deserialize(doc).expect("yaml"))
            .collect(),
    )
}

fn object<'a>(docs: &'a [Value], kind: &str, name: &str) -> &'a Value {
    docs.iter()
        .find(|d| d["kind"] == kind && d["metadata"]["name"] == name)
        .unwrap_or_else(|| panic!("no {kind} {name}"))
}

/// The backend container's `EGRET_AIRFLOW__*` variables as the pod would get them. A Secret
/// reference is read from the rendered Secret, or from `own` (`name/key`) for the operator's.
fn airflow_env(docs: &[Value], own: &[(&str, &str)]) -> BTreeMap<String, String> {
    for map in docs.iter().filter(|d| d["kind"] == "ConfigMap") {
        let text = serde_norway::to_string(map).expect("yaml");
        assert!(!text.contains("AIRFLOW__DATABASE__ADMIN_URL"), "{text}");
        assert!(!text.contains("admin:p,w"), "{text}");
    }
    let env =
        &object(docs, "Deployment", "egret")["spec"]["template"]["spec"]["containers"][0]["env"];
    env.as_sequence()
        .expect("env")
        .iter()
        .filter_map(|e| {
            let name = e["name"].as_str().expect("name");
            if !name.starts_with("EGRET_AIRFLOW__") {
                return None;
            }
            let value = match e["value"].as_str() {
                Some(v) => v.to_string(),
                None => {
                    let r = &e["valueFrom"]["secretKeyRef"];
                    let secret = r["name"].as_str().expect("secret name");
                    let key = r["key"].as_str().expect("secret key");
                    let full = format!("{secret}/{key}");
                    match own.iter().find(|(k, _)| *k == full) {
                        Some((_, v)) => v.to_string(),
                        None => object(docs, "Secret", secret)["stringData"][key]
                            .as_str()
                            .unwrap_or_else(|| panic!("no {full}"))
                            .to_string(),
                    }
                }
            };
            Some((name.to_string(), value))
        })
        .collect()
}

/// `Config::load` with exactly `env` and no file.
#[allow(clippy::result_large_err)] // `Jail` returns figment's error
fn load(env: &BTreeMap<String, String>) -> AirflowConfig {
    let mut loaded = None;
    figment::Jail::expect_with(|jail| {
        jail.clear_env();
        for (k, v) in env {
            jail.set_env(k, v);
        }
        loaded = Some(Config::load()?.airflow);
        Ok(())
    });
    loaded.expect("loaded")
}

#[test]
fn the_loader_reads_exactly_what_the_chart_renders() {
    let url = format!("airflow.database.adminUrl={ADMIN_URL}").replace(',', "\\,");
    let url = url.replace('}', "\\}");
    let Some(docs) = render(ON, &["--set-string", &url]) else {
        return;
    };
    let env = airflow_env(&docs, &[]);
    assert_eq!(
        env.keys().collect::<Vec<_>>(),
        [
            "EGRET_AIRFLOW__DATABASE__ADMIN_URL",
            "EGRET_AIRFLOW__DATABASE__EGRESS",
            "EGRET_AIRFLOW__ENABLED",
            "EGRET_AIRFLOW__IMAGE",
            "EGRET_AIRFLOW__LOGS__EGRESS",
            "EGRET_AIRFLOW__LOGS__PREFIX",
            "EGRET_AIRFLOW__MAX_TASK_PODS",
            "EGRET_AIRFLOW__NAMESPACES",
        ]
    );
    let a = load(&env);
    assert!(a.enabled);
    assert_eq!(a.namespaces, ["af-a", "true"]);
    assert_eq!(a.image, "registry.example/egret-airflow:1");
    assert_eq!(a.max_task_pods, 7);
    assert_eq!(
        (a.logs.bucket.as_str(), a.logs.prefix.as_str()),
        ("", "airflow/")
    );
    assert_eq!(a.database.admin_url, ADMIN_URL);
    assert_eq!(
        a.database.egress,
        [serde_json::json!({ "cidr": "203.0.113.10/32", "port": 5432 })]
    );
    assert_eq!(
        a.logs.egress,
        [serde_json::json!({
            "namespace": "store",
            "podSelector": { "app": "rustfs", "app.kubernetes.io/name": "a \"b\" <c>" },
            "port": 9000,
        })]
    );
}

#[test]
fn the_admin_url_of_an_own_secret_is_read_from_it() {
    let Some(docs) = render(ON, &["--set", "airflow.database.existingSecret=mine"]) else {
        return;
    };
    let a = load(&airflow_env(&docs, &[("mine/admin-url", ADMIN_URL)]));
    assert_eq!(a.database.admin_url, ADMIN_URL);
    let secret = object(&docs, "Secret", "egret-secrets");
    assert!(secret["stringData"]["airflow-admin-url"].is_null());
}

#[test]
fn the_default_priority_class_reaches_the_loader() {
    let Some(docs) = render(ON, &["--set", "airflow.defaultPriorityClass=site-default"]) else {
        return;
    };
    let a = load(&airflow_env(&docs, &[]));
    assert_eq!(a.default_priority_class, "site-default");
}

#[test]
fn without_an_admin_url_the_mode_is_supplied() {
    let Some(docs) = render(ON, &[]) else { return };
    let env = airflow_env(&docs, &[]);
    assert!(!env.contains_key("EGRET_AIRFLOW__DATABASE__ADMIN_URL"));
    assert_eq!(load(&env).database.admin_url, "");
}

#[test]
fn with_airflow_off_the_backend_gets_none_of_it() {
    let off = ON.replace("enabled: true\n", "enabled: false\n");
    let Some(docs) = render(
        &off,
        &["--set", "airflow.database.adminUrl=postgres://a@b/c"],
    ) else {
        return;
    };
    assert!(airflow_env(&docs, &[]).is_empty());
    assert_eq!(load(&BTreeMap::new()), AirflowConfig::default());
}

#[test]
fn the_chart_opens_the_port_the_listener_takes() {
    let Some(docs) = render(ON, &[]) else { return };
    let ports = &object(&docs, "Service", "egret")["spec"]["ports"];
    let airflow = ports
        .as_sequence()
        .expect("ports")
        .iter()
        .find(|p| p["name"] == "airflow")
        .expect("no airflow port");
    let port = u64::from(egret_airflow::INTERNAL_PORT);
    assert_eq!(airflow["port"].as_u64(), Some(port));
    assert_eq!(airflow["targetPort"].as_u64(), Some(port));
}
