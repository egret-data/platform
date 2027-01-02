//! The Kubernetes objects of an instance (design section 7), rendered and applied to the fake
//! client. The mounts are compared with the table of section 7, so a new mount fails here.

use std::collections::{BTreeMap, BTreeSet};

use egret_airflow::manifests::{
    apply, config_objects, migration_job, migration_state, remove, workload_objects, InstanceSpec,
    ManifestError, Material, MigrationState,
};
use egret_airflow::{InstanceKeys, SigningKey};
use egret_provisioner::kube_client::FakeKube;
use serde_json::{json, Value};
use uuid::Uuid;

const DB_URL: &str = "postgresql+psycopg2://u:pw-DBSECRET@db:5432/d";
const PEM: &str = "-----BEGIN PRIVATE KEY-----\nSIGNSECRET\n-----END PRIVATE KEY-----\n";
const FERNET: &str = "FERNETSECRET";
const API_SECRET: &str = "APISECRET";

fn spec(production: bool) -> InstanceSpec {
    InstanceSpec {
        id: Uuid::from_u128(u128::MAX),
        workspace: Uuid::from_u128(7),
        // the longest a namespace name can be
        namespace: "n".repeat(63),
        image: "registry.example/egret-airflow:1".into(),
        max_task_pods: 20,
        production,
        default_priority_class: String::new(),
        wait_for: ("egret.egret.svc".into(), 8080),
    }
}

fn keys() -> InstanceKeys {
    InstanceKeys {
        exec_signing: SigningKey {
            kid: "kid-1".into(),
            private_pem: PEM.into(),
        },
        fernet: FERNET.into(),
        api_secret: API_SECRET.into(),
    }
}

fn all(spec: &InstanceSpec, database_url: &str) -> Vec<Value> {
    let keys = keys();
    let public_keys = json!({ "keys": [{ "kid": "egret-1" }] });
    let material = Material {
        database_url,
        keys: &keys,
        public_keys: &public_keys,
    };
    let mut objects = config_objects(spec, &material).expect("config");
    objects.push(migration_job(spec));
    objects.extend(workload_objects(spec));
    objects
}

fn of_kind<'a>(objects: &'a [Value], kind: &'a str) -> impl Iterator<Item = &'a Value> {
    objects.iter().filter(move |o| o["kind"] == kind)
}

fn name(o: &Value) -> &str {
    o["metadata"]["name"].as_str().expect("name")
}

fn component(o: &Value) -> &str {
    o["metadata"]["labels"]["egret/component"]
        .as_str()
        .expect("component")
}

fn task_template(objects: &[Value]) -> Value {
    let map = of_kind(objects, "ConfigMap")
        .find(|o| name(o).starts_with("airflow-pod-template-"))
        .expect("pod template");
    serde_norway::from_str(map["data"]["worker.yaml"].as_str().expect("yaml")).expect("pod")
}

/// (component, pod spec, pod labels) of every pod the instance runs.
fn pods(objects: &[Value]) -> Vec<(String, Value, Value)> {
    let mut out: Vec<_> = objects
        .iter()
        .filter(|o| o["kind"] == "Deployment" || o["kind"] == "Job")
        .map(|o| {
            let t = &o["spec"]["template"];
            (
                component(o).to_string(),
                t["spec"].clone(),
                t["metadata"]["labels"].clone(),
            )
        })
        .collect();
    let task = task_template(objects);
    out.push((
        "task".into(),
        task["spec"].clone(),
        task["metadata"]["labels"].clone(),
    ));
    out
}

fn containers(pod: &Value) -> Vec<&Value> {
    ["containers", "initContainers"]
        .iter()
        .flat_map(|k| pod[*k].as_array().into_iter().flatten())
        .collect()
}

/// Every Secret a pod reads, by any route, without the instance id; `token` for an account token.
fn secrets_of(pod: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let id = format!("-{}", Uuid::from_u128(u128::MAX));
    let mut add = |n: &Value| {
        out.insert(
            n.as_str()
                .expect("secret name")
                .trim_end_matches(&id)
                .to_string(),
        );
    };
    for v in pod["volumes"].as_array().into_iter().flatten() {
        if v.get("secret").is_some() {
            add(&v["secret"]["secretName"]);
        }
        assert!(v.get("projected").is_none(), "projected volume: {v}");
    }
    for c in containers(pod) {
        for e in c["env"].as_array().into_iter().flatten() {
            if let Some(r) = e["valueFrom"].get("secretKeyRef") {
                add(&r["name"]);
            }
        }
        for e in c["envFrom"].as_array().into_iter().flatten() {
            if let Some(r) = e.get("secretRef") {
                add(&r["name"]);
            }
        }
    }
    if pod["automountServiceAccountToken"] == true {
        out.insert("token".into());
    }
    out
}

#[test]
fn each_component_gets_the_secrets_of_the_table_and_no_other() {
    let table: BTreeMap<&str, Vec<&str>> = [
        (
            "api-server",
            vec![
                "airflow-api-secret",
                "airflow-database",
                "airflow-fernet",
                "airflow-log-credential",
                "airflow-signing-key",
            ],
        ),
        (
            "scheduler",
            vec!["airflow-database", "airflow-signing-key", "token"],
        ),
        ("dag-processor", vec!["airflow-database"]),
        ("triggerer", vec!["airflow-database", "airflow-fernet"]),
        ("migration", vec!["airflow-database"]),
        ("task", vec!["airflow-log-credential"]),
    ]
    .into();
    let got: BTreeMap<String, BTreeSet<String>> = pods(&all(&spec(true), DB_URL))
        .iter()
        .map(|(c, pod, _)| (c.clone(), secrets_of(pod)))
        .collect();
    let want: BTreeMap<String, BTreeSet<String>> = table
        .into_iter()
        .map(|(c, s)| (c.to_string(), s.into_iter().map(String::from).collect()))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn no_secret_is_written_anywhere_but_in_a_secret() {
    for o in all(&spec(true), DB_URL) {
        if o["kind"] != "Secret" {
            let text = o.to_string();
            for secret in ["DBSECRET", "SIGNSECRET", FERNET, API_SECRET] {
                assert!(!text.contains(secret), "{secret} in {}", name(&o));
            }
        }
    }
}

#[test]
fn every_pod_is_confined_labelled_and_sized() {
    let s = spec(false);
    for (c, pod, labels) in pods(&all(&s, DB_URL)) {
        assert_eq!(labels["egret/instance"], s.id.to_string(), "{c}");
        assert_eq!(labels["egret/component"], c.as_str());
        assert_eq!(pod["securityContext"]["runAsNonRoot"], true, "{c}");
        assert_eq!(
            pod["securityContext"]["seccompProfile"]["type"], "RuntimeDefault",
            "{c}"
        );
        let account = match c.as_str() {
            "scheduler" => "airflow-scheduler",
            "task" => "airflow-worker",
            _ => "airflow-component",
        };
        assert_eq!(pod["serviceAccountName"], account, "{c}");
        assert_eq!(pod["automountServiceAccountToken"], c == "scheduler", "{c}");
        // the admission policy refuses a priority class on a task pod
        let priority = (c != "task").then_some("egret-airflow-component");
        assert_eq!(pod["priorityClassName"].as_str(), priority, "{c}");
        let volumes: BTreeSet<&str> = pod["volumes"]
            .as_array()
            .expect("volumes")
            .iter()
            .map(|v| v["name"].as_str().expect("name"))
            .collect();
        for container in containers(&pod) {
            assert_eq!(container["image"], s.image.as_str(), "{c}");
            let sc = &container["securityContext"];
            assert_eq!(sc["readOnlyRootFilesystem"], true, "{c}");
            assert_eq!(sc["allowPrivilegeEscalation"], false, "{c}");
            assert_eq!(sc["capabilities"]["drop"], json!(["ALL"]), "{c}");
            for r in ["requests", "limits"] {
                assert!(container["resources"][r]["cpu"].is_string(), "{c} {r}");
                assert!(container["resources"][r]["memory"].is_string(), "{c} {r}");
            }
            for m in container["volumeMounts"].as_array().into_iter().flatten() {
                assert!(
                    volumes.contains(m["name"].as_str().expect("name")),
                    "{c} {m}"
                );
            }
        }
    }
}

#[test]
fn every_component_has_the_variables_of_egrets_package() {
    let s = spec(false);
    let objects = all(&s, DB_URL);
    let config = of_kind(&objects, "ConfigMap")
        .find(|o| name(o).starts_with("airflow-config-"))
        .expect("config");
    assert_eq!(
        config["data"]["EGRET_AIRFLOW_INSTANCE_ID"],
        s.id.to_string()
    );
    assert_eq!(
        config["data"]["EGRET_AIRFLOW_WORKSPACE_ID"],
        s.workspace.to_string()
    );
    assert_eq!(
        config["data"]["AIRFLOW__CORE__EXECUTOR"],
        "KubernetesExecutor"
    );
    // the root filesystem is read only, and airflow writes its file at every start
    assert_eq!(config["data"]["AIRFLOW_CONFIG"], "/tmp/airflow.cfg");
    // airflow checks a token against the key's thumbprint, so a kid of our own breaks every task
    assert!(config["data"].get("AIRFLOW__API_AUTH__JWT_KID").is_none());
    for (c, pod, _) in pods(&objects) {
        let main = &pod["containers"][0];
        assert_eq!(
            main["envFrom"],
            json!([{ "configMapRef": { "name": name(config) } }]),
            "{c}"
        );
        let keys = main["env"]
            .as_array()
            .expect("env")
            .iter()
            .find(|e| e["name"] == "EGRET_AIRFLOW_PUBLIC_KEYS")
            .expect("public keys");
        assert!(
            keys["value"]
                .as_str()
                .expect("path")
                .ends_with("/jwks.json"),
            "{c}"
        );
    }
}

#[test]
fn a_task_pod_writes_egrets_public_keys_without_a_new_volume() {
    let objects = all(&spec(false), DB_URL);
    let task = task_template(&objects);
    let init = &task["spec"]["initContainers"][0];
    let from = &init["env"][0]["valueFrom"]["configMapKeyRef"];
    assert!(of_kind(&objects, "ConfigMap")
        .any(|o| name(o) == from["name"]
            && o["data"][from["key"].as_str().expect("key")].is_string()));
    assert_eq!(
        task["spec"]["volumes"].as_array().expect("volumes").len(),
        3
    );
}

#[test]
fn production_has_two_api_servers_with_a_pre_stop_and_a_budget() {
    for (production, replicas) in [(false, 1), (true, 2)] {
        let objects = all(&spec(production), DB_URL);
        for d in of_kind(&objects, "Deployment") {
            let want = if component(d) == "api-server" {
                replicas
            } else {
                1
            };
            assert_eq!(d["spec"]["replicas"], want, "{}", name(d));
        }
        let api = of_kind(&objects, "Deployment")
            .find(|d| component(d) == "api-server")
            .expect("api");
        let pre_stop = &api["spec"]["template"]["spec"]["containers"][0]["lifecycle"]["preStop"];
        assert_eq!(pre_stop.is_object(), production);
        assert_eq!(
            of_kind(&objects, "PodDisruptionBudget").count(),
            usize::from(production)
        );
    }
}

#[test]
fn names_hold_the_instance_id_and_fit() {
    let s = spec(true);
    let objects = all(&s, DB_URL);
    assert_eq!(of_kind(&objects, "Deployment").count(), 4);
    assert_eq!(of_kind(&objects, "Service").count(), 1);
    assert_eq!(of_kind(&objects, "Job").count(), 1);
    for o in &objects {
        assert_eq!(o["metadata"]["namespace"], s.namespace.as_str());
        assert!(name(o).len() <= 63, "{}", name(o));
        // the one name the admission policy fixes
        if name(o) != "egret-airflow-admission" {
            assert!(name(o).ends_with(&s.id.to_string()), "{}", name(o));
        }
    }
}

#[test]
fn the_admission_config_map_names_the_default_priority_class_only_when_there_is_one() {
    let admission = |spec: &InstanceSpec| {
        all(spec, DB_URL)
            .into_iter()
            .find(|o| name(o) == "egret-airflow-admission")
            .expect("admission config")["data"]
            .clone()
    };
    let mut s = spec(false);
    assert!(admission(&s).get("priorityClass").is_none());
    s.default_priority_class = "site-default".into();
    assert_eq!(admission(&s)["priorityClass"], "site-default");
    // and no pod of Egret's names it
    assert!(!task_template(&all(&s, DB_URL))
        .to_string()
        .contains("site-default"));
}

#[test]
fn a_setting_with_quotes_percent_or_a_line_break_stays_one_value() {
    let mut s = spec(false);
    s.image = "reg/a\"b'c%d\n  - name: x:1".into();
    let url = "postgresql://u:p%40\"\n@db/d";
    let objects = all(&s, url);
    let task = task_template(&objects);
    assert_eq!(task["spec"]["containers"][0]["image"], s.image.as_str());
    assert_eq!(
        task["spec"]["containers"]
            .as_array()
            .expect("containers")
            .len(),
        1
    );
    let db = of_kind(&objects, "Secret")
        .find(|o| name(o).starts_with("airflow-database-"))
        .expect("db");
    assert_eq!(db["stringData"]["url"], url);
}

#[tokio::test]
async fn applying_twice_changes_nothing() {
    let s = spec(true);
    let kube = FakeKube::default();
    let objects = all(&s, DB_URL);
    apply(&kube, s.id, &objects).await.expect("first");
    let first = kube.applied.lock().unwrap().clone();
    for o in first.values() {
        kube.set_live(o.clone());
    }
    kube.applied.lock().unwrap().clear();
    apply(&kube, s.id, &objects).await.expect("second");
    let second = kube.applied.lock().unwrap().clone();
    // a Job cannot be changed and runs once: it is not sent again
    let mut expected = first;
    expected.retain(|k, _| !k.starts_with("Job/"));
    assert_eq!(second, expected);
}

#[tokio::test]
async fn an_object_egret_did_not_make_is_not_overwritten_or_removed() {
    let s = spec(false);
    let objects = all(&s, DB_URL);
    for labels in [
        json!({}),
        json!({ "egret/instance": Uuid::nil().to_string() }),
    ] {
        let kube = FakeKube::default();
        let theirs = name(of_kind(&objects, "Service").next().expect("service")).to_string();
        kube.set_live(
            json!({ "kind": "Service", "metadata": { "name": theirs, "labels": labels } }),
        );
        let err = apply(&kube, s.id, &objects).await.expect_err("foreign");
        assert!(
            matches!(&err, ManifestError::NotOurs { kind, name } if kind == "Service" && *name == theirs),
            "{err}"
        );
        assert!(
            kube.applied.lock().unwrap().is_empty(),
            "nothing is written"
        );
        remove(&kube, &s).await.expect("remove");
        let gone = format!("Service/{theirs}");
        assert!(!kube.deleted.lock().unwrap().contains(&gone));
    }
}

#[tokio::test]
async fn remove_deletes_what_apply_made() {
    let s = spec(true);
    let kube = FakeKube::default();
    let objects = all(&s, DB_URL);
    apply(&kube, s.id, &objects).await.expect("apply");
    let applied = kube.applied.lock().unwrap().clone();
    for o in applied.values() {
        kube.set_live(o.clone());
    }
    remove(&kube, &s).await.expect("remove");
    let mut deleted: BTreeSet<String> = kube.deleted.lock().unwrap().iter().cloned().collect();
    deleted.extend(kube.deleted_background.lock().unwrap().iter().cloned());
    assert_eq!(deleted, applied.keys().cloned().collect());
}

#[tokio::test]
async fn the_migration_result_is_the_pods_status() {
    let s = spec(false);
    let pod = |phase: &str, exit: i32| {
        json!({
            "metadata": { "labels": { "egret/component": "migration", "egret/instance": s.id.to_string() } },
            "status": { "phase": phase, "containerStatuses": [{ "state": { "terminated": { "exitCode": exit } } }] },
        })
    };
    for (pods, want) in [
        (vec![], MigrationState::Pending),
        (vec![pod("Running", 0)], MigrationState::Pending),
        (vec![pod("Succeeded", 0)], MigrationState::Succeeded),
        (
            vec![pod("Failed", 3)],
            MigrationState::Failed { exit_code: Some(3) },
        ),
    ] {
        let kube = FakeKube::default();
        *kube.live_pods.lock().unwrap() = pods;
        assert_eq!(migration_state(&kube, &s).await.expect("state"), want);
    }
    assert_eq!(migration_job(&s)["spec"]["backoffLimit"], 0);
    assert_eq!(
        migration_job(&s)["spec"]["template"]["spec"]["restartPolicy"],
        "Never"
    );
}

#[test]
fn author_code_starts_only_once_the_policies_hold() {
    let spec = spec(false);
    for object in workload_objects(&spec) {
        if object["kind"] != "Deployment" {
            continue;
        }
        let name = object["metadata"]["labels"]["egret/component"]
            .as_str()
            .unwrap();
        let init = &object["spec"]["template"]["spec"]["initContainers"];
        if matches!(name, "dag-processor" | "triggerer") {
            assert_eq!(init[0]["image"], spec.image.as_str(), "{name}");
            assert_eq!(init[0]["env"][0]["value"], "egret.egret.svc:8080", "{name}");
        } else {
            assert!(init.is_null(), "{name}");
        }
    }
}
