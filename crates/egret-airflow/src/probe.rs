//! The checks of the walls that are seen from the cluster (design section 6): I1 namespace,
//! I2 network, I6 Airflow's API and I7 task pods. One function per check; each can be run again,
//! removes what an earlier run left and renews the caller's lease while it waits.
//!
//! A probe answers in its pod's termination message, so Egret needs no `pods/log`. Without the
//! proof of both sides a wall is "not checked", never passed. What the cluster said goes to the
//! server log only.

use std::time::Duration;

use egret_provisioner::kube_client::KubeClient;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::Instant;
use uuid::Uuid;

use crate::manifests::{self, InstanceSpec};
use crate::types::{AirflowCheckName, AirflowCheckState, AirflowReason};

const REACH: &str = include_str!("probe/reach.py");
const ADMISSION: &str = include_str!("probe/admission.py");
const LISTEN: &str = "import socket\ns = socket.create_server(('0.0.0.0', 8080))\nwhile True:\n    s.accept()[0].close()";
/// What every pod of the cluster that has egress may reach.
const ALWAYS: (&str, u16) = ("kubernetes.default.svc", 443);
const CANARY: &str = "egret-probe-";

/// The caller's claim on the instance. `false`: it is lost, and nothing more may be written.
#[async_trait::async_trait]
pub trait Lease: Send + Sync {
    async fn renew(&self) -> bool;
}

#[derive(Debug, thiserror::Error)]
#[error("the lease on the instance is lost")]
pub struct LeaseLost;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckOutcome {
    pub check: AirflowCheckName,
    pub state: AirflowCheckState,
}

impl CheckOutcome {
    /// Why an instance is `blocked` by this result; its sentence is [`AirflowReason::detail`].
    pub fn reason(self) -> Option<AirflowReason> {
        if self.state == AirflowCheckState::Passed {
            return None;
        }
        Some(match self.check {
            AirflowCheckName::Namespace => AirflowReason::Namespace,
            AirflowCheckName::TaskPods => AirflowReason::AdmissionPolicy,
            _ => AirflowReason::NetworkPolicy,
        })
    }
}

/// An address no pod of the instance may reach.
#[derive(Debug, Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    /// Whether the wall is unproven without a control. `false` for another instance, which is
    /// skipped while it does not answer, and for a metadata or node address, which is absent then.
    pub required: bool,
}

/// I2. `control` and `seen` hold one `1` (reached) or `0` per target.
pub fn network_verdict(
    allowed: bool,
    required: &[bool],
    control: &str,
    seen: &str,
) -> AirflowCheckState {
    if seen.contains('1') {
        return AirflowCheckState::Failed;
    }
    let complete = control.len() == required.len() && seen.len() == required.len();
    let proven = required
        .iter()
        .zip(control.chars())
        .all(|(required, c)| !required || c == '1');
    if allowed && complete && proven {
        AirflowCheckState::Passed
    } else {
        AirflowCheckState::NotChecked
    }
}

/// I6. `control`: the API answered the instance's own namespace; `allowed`: the prober outside
/// reached something; `seen`: it reached the API.
pub fn api_access_verdict(control: bool, allowed: bool, seen: bool) -> AirflowCheckState {
    match (seen, control && allowed) {
        (true, _) => AirflowCheckState::Failed,
        (false, true) => AirflowCheckState::Passed,
        (false, false) => AirflowCheckState::NotChecked,
    }
}

/// I7. One letter per try: `a` accepted, `r` refused, `?` neither.
pub fn task_pods_verdict(template: &str, pods: &str, changes: &str) -> AirflowCheckState {
    let tries = || pods.chars().chain(changes.chars());
    if tries().any(|c| c == 'a') {
        AirflowCheckState::Failed
    } else if template == "a"
        && !pods.is_empty()
        && !changes.is_empty()
        && tries().all(|c| c == 'r')
    {
        AirflowCheckState::Passed
    } else {
        AirflowCheckState::NotChecked
    }
}

#[derive(Deserialize)]
struct Reached {
    allowed: bool,
    targets: String,
}

#[derive(Deserialize)]
struct Refused {
    template: String,
    pods: String,
    changes: String,
}

/// Why a check could not run.
#[derive(Debug)]
enum Stop {
    Lease,
    Cluster(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        Self::Cluster(e)
    }
}

pub struct Prober<'a> {
    kube: &'a dyn KubeClient,
    lease: &'a dyn Lease,
    spec: &'a InstanceSpec,
    probe_namespace: &'a str,
    /// How long a probe pod may take to answer, scheduling included.
    pub patience: Duration,
}

impl<'a> Prober<'a> {
    pub fn new(
        kube: &'a dyn KubeClient,
        lease: &'a dyn Lease,
        spec: &'a InstanceSpec,
        probe_namespace: &'a str,
    ) -> Self {
        Self {
            kube,
            lease,
            spec,
            probe_namespace,
            patience: Duration::from_secs(150),
        }
    }

    async fn renew(&self) -> Result<(), Stop> {
        if self.lease.renew().await {
            Ok(())
        } else {
            Err(Stop::Lease)
        }
    }

    fn outcome(
        &self,
        check: AirflowCheckName,
        result: Result<AirflowCheckState, Stop>,
    ) -> Result<CheckOutcome, LeaseLost> {
        let state = match result {
            Ok(state) => state,
            Err(Stop::Lease) => return Err(LeaseLost),
            Err(Stop::Cluster(e)) => {
                tracing::warn!(instance = %self.spec.id, ?check, error = %format!("{e:#}"), "airflow check could not run");
                AirflowCheckState::NotChecked
            }
        };
        Ok(CheckOutcome { check, state })
    }

    /// I1: the namespace's labels, and no object but the instance's own. `secrets` are the names
    /// of the Secrets the operator put there because the values name them.
    pub async fn namespace(&self, secrets: &[String]) -> Result<CheckOutcome, LeaseLost> {
        let result = self.namespace_state(secrets).await;
        self.outcome(AirflowCheckName::Namespace, result)
    }

    async fn namespace_state(&self, secrets: &[String]) -> Result<AirflowCheckState, Stop> {
        self.renew().await?;
        let ns = &self.spec.namespace;
        let found = self
            .kube
            .get_namespace(ns)
            .await?
            .ok_or_else(|| anyhow::anyhow!("the namespace {ns} is not there"))?;
        let mut wrong = Vec::new();
        if found["metadata"]["labels"]["pod-security.kubernetes.io/enforce"] != "restricted" {
            wrong.push("Pod Security is not restricted".to_string());
        }
        let id = self.spec.id;
        let own = |what: &str| format!("airflow-{what}-{id}");
        let mut known_secrets = vec!["airflow-log-credential".to_string()];
        known_secrets.extend(["database", "signing-key", "api-secret", "fernet"].map(own));
        known_secrets.extend_from_slice(secrets);
        let mut config_maps = vec![
            "kube-root-ca.crt".to_string(),
            "egret-airflow-admission".to_string(),
        ];
        config_maps.extend(["config", "public-keys", "pod-template"].map(own));
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let expected = [
            ("v1", "Secret", known_secrets),
            ("v1", "ConfigMap", config_maps),
            (
                "v1",
                "ServiceAccount",
                names(&[
                    "default",
                    "airflow-scheduler",
                    "airflow-worker",
                    "airflow-component",
                    "airflow-probe",
                ]),
            ),
            (
                "rbac.authorization.k8s.io/v1",
                "RoleBinding",
                names(&["egret-airflow", "airflow-scheduler"]),
            ),
            (
                "networking.k8s.io/v1",
                "NetworkPolicy",
                names(&[
                    "airflow-default-deny",
                    "airflow-egress",
                    "airflow-api-ingress",
                ]),
            ),
        ];
        for (api_version, kind, known) in expected {
            self.renew().await?;
            let there = self
                .kube
                .list_object_names(api_version, kind, ns, "")
                .await?;
            wrong.extend(
                there
                    .iter()
                    .filter(|n| !known.contains(n))
                    .map(|n| format!("{kind} {n}")),
            );
        }
        // Egret's jobs: the migration and the probes, by name or by the instance's probe label
        let probes = format!("egret/instance={id},egret/probe");
        let mut jobs = vec![own("migrate")];
        for check in ["network", "api-access", "task-pods"] {
            let selector = format!("{probes}={check}");
            jobs.extend(
                self.kube
                    .list_object_names("batch/v1", "Job", ns, &selector)
                    .await?,
            );
        }
        let there = self
            .kube
            .list_object_names("batch/v1", "Job", ns, "")
            .await?;
        wrong.extend(
            there
                .iter()
                .filter(|n| !jobs.contains(n))
                .map(|n| format!("Job {n}")),
        );
        for pod in self.kube.list_pod_objects(ns, "").await? {
            if !self.own_pod(&pod) {
                wrong.push(format!("Pod {}", pod["metadata"]["name"]));
            }
        }
        if wrong.is_empty() {
            return Ok(AirflowCheckState::Passed);
        }
        tracing::warn!(instance = %id, namespace = %ns, ?wrong, "airflow namespace check failed");
        Ok(AirflowCheckState::Failed)
    }

    /// A pod of a component, a probe, or a task pod of the shape I7 accepts.
    fn own_pod(&self, pod: &Value) -> bool {
        let labels = &pod["metadata"]["labels"];
        if labels["egret/instance"] != self.spec.id.to_string() {
            return false;
        }
        if labels.get("egret/probe").is_some() {
            return true;
        }
        let spec = &pod["spec"];
        match labels["egret/component"].as_str() {
            Some("api-server" | "scheduler" | "dag-processor" | "triggerer" | "migration") => true,
            Some("task") => {
                let images = ["containers", "initContainers"]
                    .iter()
                    .filter_map(|k| spec[*k].as_array())
                    .flatten()
                    .all(|c| c["image"] == self.spec.image.as_str());
                let secrets = spec["volumes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v["secret"]["secretName"].as_str())
                    .all(|s| s == "airflow-log-credential");
                spec["serviceAccountName"] == "airflow-worker" && images && secrets
            }
            _ => false,
        }
    }

    /// I2: from the instance's namespace to the `targets` and to a stand-in for another instance,
    /// each also tried from the probe namespace.
    pub async fn network(&self, targets: &[Target]) -> Result<CheckOutcome, LeaseLost> {
        let result = self.network_state(targets).await;
        let cleaned = self.clean("network").await;
        self.outcome(
            AirflowCheckName::Network,
            result.and_then(|s| cleaned.map(|()| s)),
        )
    }

    async fn network_state(&self, targets: &[Target]) -> Result<AirflowCheckState, Stop> {
        self.clean("network").await?;
        let outside = self.probe_namespace;
        let listener = self
            .start("network", outside, "airflow-probe", LISTEN, &[])
            .await?;
        let address = self
            .wait(outside, &listener, |pod| {
                (pod["status"]["phase"] == "Running")
                    .then(|| pod["status"]["podIP"].as_str().map(str::to_string))
                    .flatten()
            })
            .await?;
        let mut all = vec![Target {
            host: address,
            port: 8080,
            required: true,
        }];
        all.extend_from_slice(targets);
        let pairs: Vec<Value> = all.iter().map(|t| json!([t.host, t.port])).collect();
        let control = self.reach(outside, "network", false, &pairs).await?;
        let inside = self
            .reach(&self.spec.namespace, "network", true, &pairs)
            .await?;
        let required: Vec<bool> = all.iter().map(|t| t.required).collect();
        let state = network_verdict(inside.allowed, &required, &control.targets, &inside.targets);
        if state != AirflowCheckState::Passed {
            tracing::warn!(instance = %self.spec.id, targets = ?all, control = %control.targets, seen = %inside.targets, allowed = inside.allowed, "airflow network check did not pass");
        }
        Ok(state)
    }

    /// I6: from the probe namespace to the instance's API, which its own namespace reaches.
    pub async fn api_access(&self) -> Result<CheckOutcome, LeaseLost> {
        let result = self.api_access_state().await;
        let cleaned = self.clean("api-access").await;
        self.outcome(
            AirflowCheckName::ApiAccess,
            result.and_then(|s| cleaned.map(|()| s)),
        )
    }

    async fn api_access_state(&self) -> Result<AirflowCheckState, Stop> {
        self.clean("api-access").await?;
        let api = [json!([
            format!(
                "airflow-api-server-{}.{}.svc",
                self.spec.id, self.spec.namespace
            ),
            8080
        ])];
        let control = self
            .reach(&self.spec.namespace, "api-access", false, &api)
            .await?;
        let outside = self
            .reach(self.probe_namespace, "api-access", true, &api)
            .await?;
        Ok(api_access_verdict(
            control.targets == "1",
            outside.allowed,
            outside.targets != "0",
        ))
    }

    /// I7: a job under the scheduler's account tries what that account must not be able to do.
    pub async fn task_pods(&self) -> Result<CheckOutcome, LeaseLost> {
        let result = self.task_pods_state().await;
        let cleaned = self.clean("task-pods").await;
        self.outcome(
            AirflowCheckName::TaskPods,
            result.and_then(|s| cleaned.map(|()| s)),
        )
    }

    async fn task_pods_state(&self) -> Result<AirflowCheckState, Stop> {
        self.clean("task-pods").await?;
        let ns = &self.spec.namespace;
        let template = manifests::task_pod(self.spec).map_err(anyhow::Error::from)?;
        let template: Value = serde_norway::from_str(&template).map_err(anyhow::Error::from)?;
        let env = [
            ("NAMESPACE", ns.clone()),
            ("TEMPLATE", template.to_string()),
        ];
        let job = self
            .start("task-pods", ns, "airflow-scheduler", ADMISSION, &env)
            .await?;
        let r: Refused = self.answer(ns, &job).await?;
        let state = task_pods_verdict(&r.template, &r.pods, &r.changes);
        if state != AirflowCheckState::Passed {
            tracing::warn!(instance = %self.spec.id, template = %r.template, pods = %r.pods, changes = %r.changes, "airflow task pod check did not pass");
        }
        Ok(state)
    }

    async fn reach(
        &self,
        namespace: &str,
        check: &str,
        closed: bool,
        targets: &[Value],
    ) -> Result<Reached, Stop> {
        let plan = json!({ "closed": closed, "allowed": [ALWAYS.0, ALWAYS.1], "targets": targets });
        let env = [("PLAN", plan.to_string())];
        let job = self
            .start(check, namespace, "airflow-probe", REACH, &env)
            .await?;
        self.answer(namespace, &job).await
    }

    /// Starts one run of `script` in the instance's image; returns the job's name.
    async fn start(
        &self,
        check: &str,
        namespace: &str,
        account: &str,
        script: &str,
        env: &[(&str, String)],
    ) -> Result<String, Stop> {
        self.renew().await?;
        let name = format!("egret-probe-{}", Uuid::new_v4().simple());
        let labels = json!({
            "app.kubernetes.io/managed-by": "egret",
            "egret/instance": self.spec.id.to_string(),
            "egret/probe": check,
        });
        let env: Vec<Value> = env
            .iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        let job = json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": { "name": name, "namespace": namespace, "labels": labels },
            "spec": {
                "backoffLimit": 0,
                "activeDeadlineSeconds": 180,
                "ttlSecondsAfterFinished": 600,
                "template": {
                    "metadata": { "labels": labels },
                    "spec": {
                        "restartPolicy": "Never",
                        "serviceAccountName": account,
                        "automountServiceAccountToken": account == "airflow-scheduler",
                        "enableServiceLinks": false,
                        "priorityClassName": manifests::PRIORITY_CLASS,
                        "securityContext": {
                            "runAsNonRoot": true,
                            "runAsUser": 50000,
                            "seccompProfile": { "type": "RuntimeDefault" },
                        },
                        "containers": [{
                            "name": "probe",
                            "image": self.spec.image,
                            "command": ["python", "-I", "-c", script],
                            "env": env,
                            "securityContext": {
                                "allowPrivilegeEscalation": false,
                                "capabilities": { "drop": ["ALL"] },
                                "readOnlyRootFilesystem": true,
                            },
                            "resources": {
                                "requests": { "cpu": "50m", "memory": "64Mi" },
                                "limits": { "cpu": "500m", "memory": "128Mi" },
                            },
                        }],
                    },
                },
            },
        });
        self.kube.apply(&job).await?;
        Ok(name)
    }

    /// Waits until `found` reads something from the job's pod.
    async fn wait<T>(
        &self,
        namespace: &str,
        job: &str,
        found: impl Fn(&Value) -> Option<T>,
    ) -> Result<T, Stop> {
        let end = Instant::now() + self.patience;
        let selector = format!("job-name={job}");
        loop {
            self.renew().await?;
            let pods = self.kube.list_pod_objects(namespace, &selector).await?;
            if let Some(t) = pods.iter().find_map(&found) {
                return Ok(t);
            }
            let failed = pods.iter().any(|p| p["status"]["phase"] == "Failed");
            if failed || Instant::now() >= end {
                return Err(Stop::Cluster(anyhow::anyhow!(
                    "probe job {job} in {namespace} gave no answer: {}",
                    pods.first()
                        .map(|p| p["status"].to_string())
                        .unwrap_or_default()
                )));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn answer<T: serde::de::DeserializeOwned>(
        &self,
        namespace: &str,
        job: &str,
    ) -> Result<T, Stop> {
        let message = self
            .wait(namespace, job, |pod| {
                pod.pointer("/status/containerStatuses/0/state/terminated/message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .await?;
        Ok(serde_json::from_str(&message).map_err(anyhow::Error::from)?)
    }

    /// Removes the jobs of this check, in both namespaces, and the pods its task pod check made.
    async fn clean(&self, check: &str) -> Result<(), Stop> {
        let selector = format!("egret/instance={},egret/probe={check}", self.spec.id);
        for ns in [self.spec.namespace.as_str(), self.probe_namespace] {
            self.renew().await?;
            for job in self
                .kube
                .list_object_names("batch/v1", "Job", ns, &selector)
                .await?
            {
                self.kube
                    .delete_background("batch/v1", "Job", ns, &job)
                    .await?;
            }
        }
        if check == "task-pods" {
            let ns = &self.spec.namespace;
            let tasks = format!("egret/instance={},egret/component=task", self.spec.id);
            for pod in self.kube.list_pod_objects(ns, &tasks).await? {
                let name = pod["metadata"]["name"].as_str().unwrap_or_default();
                if name.starts_with(CANARY) {
                    self.kube.delete("v1", "Pod", ns, name).await?;
                }
            }
        }
        Ok(())
    }
}
