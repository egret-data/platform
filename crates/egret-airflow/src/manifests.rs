//! The Kubernetes objects of one instance (design section 7), as pure functions, and their way
//! into and out of a cluster. Which component reads which Secret is the table of that section;
//! `tests/manifests.rs` compares the two.
//!
//! One namespace holds one instance. Names carry the instance id, except the two the admission
//! policy fixes: its config map and the log credential.

use egret_provisioner::kube_client::KubeClient;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::InstanceKeys;

/// The pod of a task: the one file the backend mounts and the admission policy is tested with.
const TASK_POD: &str = include_str!("../../../deploy/helm/airflow-task-pod.yaml");

const WAIT: &str = include_str!("probe/wait.py");

/// The init step that waits for the network policies (design section 6).
fn wait_step(spec: &InstanceSpec) -> Value {
    json!({
        "name": "wait-for-policies",
        "image": spec.image,
        "command": ["python", "-I", "-c", WAIT],
        "env": [{ "name": "TARGET", "value": format!("{}:{}", spec.wait_for.0, spec.wait_for.1) }],
        "securityContext": {
            "allowPrivilegeEscalation": false,
            "capabilities": { "drop": ["ALL"] },
            "readOnlyRootFilesystem": true,
        },
        "resources": {
            "requests": { "cpu": "50m", "memory": "64Mi" },
            "limits": { "cpu": "500m", "memory": "128Mi" },
        },
    })
}

/// Fixed by the admission policy.
const ADMISSION_CONFIG: &str = "egret-airflow-admission";
/// Fixed by the admission policy. `logs.rs` writes it; here it is only mounted.
pub(crate) const LOG_CREDENTIAL: &str = "airflow-log-credential";
/// Made by the chart: components are scheduled before task pods.
pub(crate) const PRIORITY_CLASS: &str = "egret-airflow-component";

const PUBLIC_KEYS_DIR: &str = "/etc/airflow/egret-keys";
const SIGNING_KEY_DIR: &str = "/etc/airflow/signing-key";
const POD_TEMPLATE_DIR: &str = "/etc/airflow/pod";

/// What an instance's objects are made from, beside its secrets.
#[derive(Debug, Clone)]
pub struct InstanceSpec {
    pub id: Uuid,
    pub workspace: Uuid,
    pub namespace: String,
    pub image: String,
    pub max_task_pods: i32,
    /// The production tier: two API servers and a disruption budget.
    pub production: bool,
    /// The cluster's default priority class, or empty when it has none.
    pub default_priority_class: String,
    /// A host and port no pod of the instance may reach and that answers others, such as Egret's
    /// API inside the cluster. Author code waits until it is refused.
    pub wait_for: (String, u16),
}

/// The secrets an instance is configured with, and Egret's public keys.
pub struct Material<'a> {
    pub database_url: &'a str,
    pub keys: &'a InstanceKeys,
    /// A JWKS, as [`crate::KeyStore::jwks`] gives it.
    pub public_keys: &'a Value,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// An object of this name is in the namespace and this instance did not make it.
    #[error("{kind} {name} exists and Egret did not make it for this instance")]
    NotOurs { kind: String, name: String },
    #[error("the task pod template is not a pod")]
    Template,
    #[error(transparent)]
    Cluster(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationState {
    Pending,
    Succeeded,
    Failed { exit_code: Option<i64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Component {
    ApiServer,
    Scheduler,
    DagProcessor,
    Triggerer,
    Migration,
}

use Component::{ApiServer, DagProcessor, Migration, Scheduler, Triggerer};

const DEPLOYMENTS: [Component; 4] = [ApiServer, Scheduler, DagProcessor, Triggerer];

impl Component {
    fn name(self) -> &'static str {
        match self {
            ApiServer => "api-server",
            Scheduler => "scheduler",
            DagProcessor => "dag-processor",
            Triggerer => "triggerer",
            Migration => "migration",
        }
    }

    /// (cpu request, memory request, cpu limit, memory limit)
    fn size(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            ApiServer => ("100m", "768Mi", "1", "3Gi"),
            Scheduler => ("100m", "512Mi", "1", "2Gi"),
            DagProcessor => ("100m", "384Mi", "1", "2Gi"),
            Triggerer => ("100m", "384Mi", "1", "1Gi"),
            Migration => ("100m", "384Mi", "1", "1Gi"),
        }
    }
}

fn object_name(spec: &InstanceSpec, what: &str) -> String {
    format!("airflow-{what}-{}", spec.id)
}

fn labels(spec: &InstanceSpec, component: Option<Component>) -> Value {
    let mut labels = json!({
        "app.kubernetes.io/managed-by": "egret",
        "egret/instance": spec.id.to_string(),
    });
    if let Some(c) = component {
        labels["egret/component"] = c.name().into();
    }
    labels
}

fn object(
    spec: &InstanceSpec,
    api_version: &str,
    kind: &str,
    name: &str,
    component: Option<Component>,
) -> Value {
    json!({
        "apiVersion": api_version,
        "kind": kind,
        "metadata": { "name": name, "namespace": spec.namespace, "labels": labels(spec, component) },
    })
}

/// The config maps and Secrets every pod of the instance is started from.
pub fn config_objects(
    spec: &InstanceSpec,
    material: &Material<'_>,
) -> Result<Vec<Value>, ManifestError> {
    let map = |name: &str, data: Value| {
        let mut o = object(spec, "v1", "ConfigMap", name, None);
        o["data"] = data;
        o
    };
    let secret = |what: &str, key: &str, value: &str| {
        let mut o = object(spec, "v1", "Secret", &object_name(spec, what), None);
        o["type"] = "Opaque".into();
        o["stringData"] = json!({ key: value });
        o
    };
    let api = format!(
        "http://{}.{}.svc:8080",
        object_name(spec, "api-server"),
        spec.namespace
    );
    let env = json!({
        "AIRFLOW_CONFIG": "/tmp/airflow.cfg",
        "AIRFLOW__CORE__EXECUTOR": "KubernetesExecutor",
        "AIRFLOW__CORE__LOAD_EXAMPLES": "false",
        "AIRFLOW__CORE__PARALLELISM": spec.max_task_pods.to_string(),
        "AIRFLOW__CORE__EXECUTION_API_SERVER_URL": format!("{api}/execution/"),
        "AIRFLOW__API__BASE_URL": api,
        "AIRFLOW__API_AUTH__JWT_ALGORITHM": "EdDSA",
        "AIRFLOW__KUBERNETES_EXECUTOR__NAMESPACE": spec.namespace,
        "AIRFLOW__KUBERNETES_EXECUTOR__POD_TEMPLATE_FILE": format!("{POD_TEMPLATE_DIR}/worker.yaml"),
        "EGRET_AIRFLOW_INSTANCE_ID": spec.id.to_string(),
        "EGRET_AIRFLOW_WORKSPACE_ID": spec.workspace.to_string(),
    });
    let mut admission = json!({ "image": spec.image, "instance": spec.id.to_string() });
    if !spec.default_priority_class.is_empty() {
        admission["priorityClass"] = spec.default_priority_class.as_str().into();
    }
    Ok(vec![
        map(ADMISSION_CONFIG, admission),
        map(&object_name(spec, "config"), env),
        map(
            &object_name(spec, "public-keys"),
            json!({ "jwks.json": material.public_keys.to_string() }),
        ),
        map(
            &object_name(spec, "pod-template"),
            json!({ "worker.yaml": task_pod(spec)? }),
        ),
        secret("database", "url", material.database_url),
        secret(
            "signing-key",
            "key.pem",
            &material.keys.exec_signing.private_pem,
        ),
        secret("api-secret", "secret", &material.keys.api_secret),
        secret("fernet", "key", &material.keys.fernet),
    ])
}

/// The template with the instance's values put into its parsed strings, so a value can never
/// add to the pod's shape.
pub(crate) fn task_pod(spec: &InstanceSpec) -> Result<String, ManifestError> {
    fn fill(value: &mut Value, image: &str, instance: &str) {
        match value {
            // the instance first: an image is taken as it is
            Value::String(s) => {
                *s = s
                    .replace("${INSTANCE}", instance)
                    .replace("${IMAGE}", image)
            }
            Value::Array(a) => a.iter_mut().for_each(|v| fill(v, image, instance)),
            Value::Object(o) => o.values_mut().for_each(|v| fill(v, image, instance)),
            _ => {}
        }
    }
    let mut pod: Value = serde_norway::from_str(TASK_POD).map_err(|_| ManifestError::Template)?;
    fill(&mut pod, &spec.image, &spec.id.to_string());
    // after the template is filled: the script is taken as it is
    pod["spec"]["initContainers"]
        .as_array_mut()
        .ok_or(ManifestError::Template)?
        .push(wait_step(spec));
    serde_norway::to_string(&pod).map_err(|_| ManifestError::Template)
}

fn secret_env(spec: &InstanceSpec, name: &str, what: &str, key: &str) -> Value {
    json!({ "name": name, "valueFrom": { "secretKeyRef": { "name": object_name(spec, what), "key": key } } })
}

fn pod(spec: &InstanceSpec, component: Component) -> Value {
    let (cpu_request, memory_request, cpu_limit, memory_limit) = component.size();
    let mut env = vec![
        json!({ "name": "EGRET_AIRFLOW_PUBLIC_KEYS", "value": format!("{PUBLIC_KEYS_DIR}/jwks.json") }),
        secret_env(
            spec,
            "AIRFLOW__DATABASE__SQL_ALCHEMY_CONN",
            "database",
            "url",
        ),
    ];
    let mut volumes = vec![
        json!({ "name": "logs", "emptyDir": { "sizeLimit": "1Gi" } }),
        json!({ "name": "tmp", "emptyDir": { "sizeLimit": "1Gi" } }),
        json!({ "name": "public-keys", "configMap": { "name": object_name(spec, "public-keys") } }),
    ];
    let mut mounts = vec![
        json!({ "name": "logs", "mountPath": "/opt/airflow/logs" }),
        json!({ "name": "tmp", "mountPath": "/tmp" }),
        json!({ "name": "public-keys", "mountPath": PUBLIC_KEYS_DIR, "readOnly": true }),
    ];
    let mut mount = |volume: Value, path: &str| {
        mounts.push(json!({ "name": volume["name"], "mountPath": path, "readOnly": true }));
        volumes.push(volume);
    };
    if matches!(component, ApiServer | Scheduler) {
        env.push(json!({
            "name": "AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH",
            "value": format!("{SIGNING_KEY_DIR}/key.pem"),
        }));
        mount(
            json!({ "name": "signing-key", "secret": { "secretName": object_name(spec, "signing-key") } }),
            SIGNING_KEY_DIR,
        );
    }
    if matches!(component, ApiServer | Triggerer) {
        env.push(secret_env(
            spec,
            "AIRFLOW__CORE__FERNET_KEY",
            "fernet",
            "key",
        ));
    }
    if component == ApiServer {
        env.push(secret_env(
            spec,
            "AIRFLOW__API__SECRET_KEY",
            "api-secret",
            "secret",
        ));
        mount(
            json!({ "name": "log-credential", "secret": { "secretName": LOG_CREDENTIAL } }),
            "/var/run/egret/log-credential",
        );
        env.push(json!({
            "name": "AWS_SHARED_CREDENTIALS_FILE",
            "value": "/var/run/egret/log-credential/credentials",
        }));
    }
    if component == Scheduler {
        mount(
            json!({ "name": "pod-template", "configMap": { "name": object_name(spec, "pod-template") } }),
            POD_TEMPLATE_DIR,
        );
    }

    let args: &[&str] = match component {
        ApiServer => &["api-server", "--workers", "1"],
        Scheduler => &["scheduler"],
        DagProcessor => &["dag-processor"],
        Triggerer => &["triggerer"],
        Migration => &["db", "migrate"],
    };
    let mut container = json!({
        "name": component.name(),
        "image": spec.image,
        "args": args,
        "env": env,
        "envFrom": [{ "configMapRef": { "name": object_name(spec, "config") } }],
        "securityContext": {
            "allowPrivilegeEscalation": false,
            "capabilities": { "drop": ["ALL"] },
            "readOnlyRootFilesystem": true,
        },
        "resources": {
            "requests": { "cpu": cpu_request, "memory": memory_request },
            "limits": { "cpu": cpu_limit, "memory": memory_limit },
        },
        "volumeMounts": mounts,
    });
    if component == ApiServer {
        container["ports"] = json!([{ "containerPort": 8080 }]);
        container["readinessProbe"] = json!({
            "httpGet": { "path": "/api/v2/monitor/health", "port": 8080 },
            "periodSeconds": 5,
            "timeoutSeconds": 5,
        });
        if spec.production {
            container["lifecycle"] =
                json!({ "preStop": { "exec": { "command": ["sleep", "10"] } } });
        }
    }
    let init = matches!(component, DagProcessor | Triggerer).then(|| wait_step(spec));
    let account = match component {
        Scheduler => "airflow-scheduler",
        _ => "airflow-component",
    };
    let mut pod = json!({
        "metadata": { "labels": labels(spec, Some(component)) },
        "spec": {
            "serviceAccountName": account,
            "automountServiceAccountToken": component == Scheduler,
            "enableServiceLinks": false,
            "priorityClassName": PRIORITY_CLASS,
            "securityContext": {
                "runAsNonRoot": true,
                "runAsUser": 50000,
                "seccompProfile": { "type": "RuntimeDefault" },
            },
            "containers": [container],
            "volumes": volumes,
        },
    });
    if let Some(step) = init {
        pod["spec"]["initContainers"] = json!([step]);
    }
    pod
}

/// The one-try job that brings the instance's database to the image's version.
pub fn migration_job(spec: &InstanceSpec) -> Value {
    let mut job = object(
        spec,
        "batch/v1",
        "Job",
        &object_name(spec, "migrate"),
        Some(Migration),
    );
    let mut template = pod(spec, Migration);
    template["spec"]["restartPolicy"] = "Never".into();
    job["spec"] = json!({ "backoffLimit": 0, "template": template });
    job
}

/// The four components, the API server's Service and, in production, its disruption budget.
pub fn workload_objects(spec: &InstanceSpec) -> Vec<Value> {
    let selector = |c: Component| json!({ "egret/instance": spec.id.to_string(), "egret/component": c.name() });
    let api_name = object_name(spec, ApiServer.name());
    let mut objects: Vec<Value> = DEPLOYMENTS
        .into_iter()
        .map(|c| {
            let name = object_name(spec, c.name());
            let mut d = object(spec, "apps/v1", "Deployment", &name, Some(c));
            let replicas = if c == ApiServer && spec.production {
                2
            } else {
                1
            };
            d["spec"] = json!({
                "replicas": replicas,
                "selector": { "matchLabels": selector(c) },
                "template": pod(spec, c),
            });
            d
        })
        .collect();
    let mut service = object(spec, "v1", "Service", &api_name, Some(ApiServer));
    service["spec"] = json!({
        "selector": selector(ApiServer),
        "ports": [{ "port": 8080, "targetPort": 8080 }],
    });
    objects.push(service);
    if spec.production {
        let mut budget = object(
            spec,
            "policy/v1",
            "PodDisruptionBudget",
            &api_name,
            Some(ApiServer),
        );
        budget["spec"] =
            json!({ "minAvailable": 1, "selector": { "matchLabels": selector(ApiServer) } });
        objects.push(budget);
    }
    objects
}

fn field<'a>(object: &'a Value, path: &str) -> &'a str {
    object
        .pointer(path)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Whether the object of this kind and name is absent, ours, or somebody else's (an error).
pub(crate) async fn exists(
    kube: &dyn KubeClient,
    id: Uuid,
    (api_version, kind, namespace, name): (&str, &str, &str, &str),
) -> Result<bool, ManifestError> {
    let Some(found) = kube
        .get_object_metadata(api_version, kind, namespace, name)
        .await?
    else {
        return Ok(false);
    };
    if field(&found, "/metadata/labels/egret~1instance") != id.to_string() {
        return Err(ManifestError::NotOurs {
            kind: kind.to_string(),
            name: name.to_string(),
        });
    }
    Ok(true)
}

fn address(o: &Value) -> (&str, &str, &str, &str) {
    (
        field(o, "/apiVersion"),
        field(o, "/kind"),
        field(o, "/metadata/namespace"),
        field(o, "/metadata/name"),
    )
}

/// Applies the instance's objects. Nothing is written if one of the names is taken by an object
/// this instance did not make. A Job that is there is left as it is: it runs once.
pub async fn apply(
    kube: &dyn KubeClient,
    id: Uuid,
    objects: &[Value],
) -> Result<(), ManifestError> {
    let mut send = Vec::with_capacity(objects.len());
    for o in objects {
        let there = exists(kube, id, address(o)).await?;
        if !(there && o["kind"] == "Job") {
            send.push(o);
        }
    }
    for o in send {
        kube.apply(o).await?;
    }
    Ok(())
}

/// Removes every object Egret made for the instance, and no other.
pub async fn remove(kube: &dyn KubeClient, spec: &InstanceSpec) -> Result<(), ManifestError> {
    let mut targets: Vec<(&str, &str, String)> = Vec::new();
    for c in DEPLOYMENTS {
        targets.push(("apps/v1", "Deployment", object_name(spec, c.name())));
    }
    let api = object_name(spec, ApiServer.name());
    targets.push(("v1", "Service", api.clone()));
    targets.push(("policy/v1", "PodDisruptionBudget", api));
    targets.push(("batch/v1", "Job", object_name(spec, "migrate")));
    targets.push(("v1", "ConfigMap", ADMISSION_CONFIG.to_string()));
    for what in ["config", "public-keys", "pod-template"] {
        targets.push(("v1", "ConfigMap", object_name(spec, what)));
    }
    for what in ["database", "signing-key", "api-secret", "fernet"] {
        targets.push(("v1", "Secret", object_name(spec, what)));
    }
    for (api_version, kind, name) in targets {
        let at = (api_version, kind, spec.namespace.as_str(), name.as_str());
        match exists(kube, spec.id, at).await {
            Ok(true) if kind == "Job" => {
                kube.delete_background(api_version, kind, &spec.namespace, &name)
                    .await?;
            }
            Ok(true) => {
                kube.delete(api_version, kind, &spec.namespace, &name)
                    .await?
            }
            Ok(false) | Err(ManifestError::NotOurs { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The migration's result, from its pod's status; logs are not read.
pub async fn migration_state(
    kube: &dyn KubeClient,
    spec: &InstanceSpec,
) -> Result<MigrationState, ManifestError> {
    let selector = format!("egret/instance={},egret/component=migration", spec.id);
    let pods = kube.list_pod_objects(&spec.namespace, &selector).await?;
    let phase = |p: &Value| field(p, "/status/phase").to_string();
    if pods.iter().any(|p| phase(p) == "Succeeded") {
        return Ok(MigrationState::Succeeded);
    }
    Ok(pods
        .iter()
        .find(|p| phase(p) == "Failed")
        .map_or(MigrationState::Pending, |p| MigrationState::Failed {
            exit_code: p
                .pointer("/status/containerStatuses/0/state/terminated/exitCode")
                .and_then(Value::as_i64),
        }))
}
