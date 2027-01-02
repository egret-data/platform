//! `dbt.job_executor = "kubernetes"` (#1034): one ephemeral Pod per job run. Implements
//! `egret_dbt::JobExecutor`.
//!
//! Shared with the session launcher (`dbt_pod_k8s`): the image, the pull secret, the namespace,
//! the cpu/memory sizes, and the pod and container hardening (`pod_security`,
//! `container_security`). What differs:
//!
//! * **One pod per run, no volume.** The checkout lives in an `emptyDir`, so nothing outlives the
//!   run. The pod only sleeps; every action (checkout, a step, reading an artifact, staging the
//!   deferral state) is an exec of `python -m egret_dbt_server.job <mode>` with the request on
//!   stdin. The pod is deleted when the run ends, is cancelled, times out, or is found orphaned.
//! * **The engine token never touches the cluster API.** It is not in the pod spec, a Secret, a
//!   label, an annotation or an argv: it travels on the exec's stdin and exists, inside the pod,
//!   only as `DBT_ENV_SECRET_*` in the environment of the one dbt process of the step (see
//!   `dbt-image/egret_dbt_server/job.py`). It is minted per step by the runner, for the run's
//!   run-as principal (annotation `egret.io/run-as-principal`), and dies with the step.
//! * **Job pods are not session pods.** They carry `app=egret-dbt` (so the chart's network
//!   policy covers them) but NOT the `egret.io/volume` label, and a `dbt-j-` name: the session
//!   launcher's `is_egret_dbt`, stale-holder and orphan-Secret sweeps never match them, and this
//!   executor only ever deletes pods with its own prefix and role label.
//! * **The reaper** (`JobRunner::reap`) stops what `pods()` lists and no queued or running run
//!   names. `pods()` lists only this install's job pods (`egret.io/dbt-instance`) that are at
//!   least a minute old AND whose `start()` is not still running in this process. That is only
//!   the in-process half: a reaper in ANOTHER replica knows nothing of it, so the runner also
//!   records the pod's name (`planned_pod_ref`, derived from the run id) as the run's `pod_ref`
//!   in the database BEFORE `start()` creates the pod; every replica then sees the pod owned by
//!   a queued or running run, however long the clone takes. Another install's pods are never
//!   returned. A pod whose egret died mid-start belongs to a run whose heartbeat goes stale: the
//!   run is settled and its pod stopped by whichever replica reaps it.
//! * **Own namespace.** Job pods live in `dbt.job_namespace`, never the session pods' namespace:
//!   egret's service account may `pods/exec` only there. They run as the chart's empty
//!   `dbt.job_service_account` (no token mounted).
//!
//! The cluster is behind the [`Cluster`] trait so the flow is tested with a recording fake; the
//! `kube` implementation ([`KubeCluster`]) is thin and is NOT exercised without a real cluster.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use egret_dbt::{GitGrants, RunPlanRow};
use egret_dbt::{
    JobExecutor, LogLine, Started, StepEnd, ARTIFACT_NAMES, INTERRUPT_GRACE, MAX_ARTIFACT_BYTES,
};
use k8s_openapi::api::core::v1::{
    Container, ExecAction, LocalObjectReference, Pod, PodSpec, Probe, ResourceRequirements,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{Api, AttachParams, DeleteParams, ListParams, PostParams};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use crate::dbt_pod_k8s::{
    container_security, empty_dir, instance_label, mount, plain, pod_security, K8sDbtConfig,
    APP_LABEL, GITD_UID,
};

pub const JOB_PREFIX: &str = "dbt-j-";
const LABEL_ROLE: &str = "egret.io/dbt-role";
const ROLE_JOB: &str = "job";
const LABEL_RUN: &str = "egret.io/dbt-run";
const LABEL_INSTANCE: &str = "egret.io/dbt-instance";
const ANN_PRINCIPAL: &str = "egret.io/run-as-principal";
const WORK_DIR: &str = "/work";
/// What `job.py put-state` answers, and what `--state` gets.
const STATE_DIR: &str = "/work/state";
/// The `gate` container: the repository credential and the engine token live there and nowhere
/// else (own uid, own mounts; see `dbt-image/egret_dbt_server/job_gate.py`).
const GATE: &str = "gate";
const DBT: &str = "dbt";
const GATE_RUN_DIR: &str = "/run/egret-gitd";
const GATE_MIRROR_DIR: &str = "/run/egret-mirror";
const GATE_CTL_DIR: &str = "/run/egret-gate-ctl";
/// Where dbt reaches the engine: the gate's proxy, on the pod's loopback, over plain http.
const PROXY_HOST: &str = "127.0.0.1";
const PROXY_PORT: u16 = 8089;
/// The gate's control listener (loopback only, bearer token in a gate-private file).
const CTL_PORT: &str = "8081";
/// A pod younger than this is never listed by `pods()` (its `pod_ref` may not be saved yet).
const ORPHAN_AFTER: Duration = Duration::from_secs(60);
/// Added to the run's timeout for the pod's own `activeDeadlineSeconds` backstop (start, checkout).
const DEADLINE_MARGIN_S: i64 = 600;
/// Slack on top of a step's timeout before egret itself kills the pod (the pod enforces it first,
/// and gives the interrupted dbt `INTERRUPT_GRACE`).
const STEP_GRACE: Duration = Duration::from_secs(25);
/// How long the `interrupt` call into a pod may take: the pod's grace, its TERM and KILL, and the
/// call itself.
const INTERRUPT_TIMEOUT: Duration = INTERRUPT_GRACE.saturating_add(Duration::from_secs(3));
const MAX_STATE_BYTES: usize = 200 * 1024 * 1024;
const MAX_LOG_LINE: usize = 8192;

/// Marks a pod as being started for as long as it lives (also on an early return or a panic).
struct Starting {
    set: Arc<Mutex<HashSet<String>>>,
    name: String,
}

impl Starting {
    fn new(set: &Arc<Mutex<HashSet<String>>>, name: &str) -> Self {
        set.lock().expect("starting").insert(name.to_string());
        Self {
            set: set.clone(),
            name: name.to_string(),
        }
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Ok(mut s) = self.set.lock() {
            s.remove(&self.name);
        }
    }
}

/// `dbt-j-<run id, hex>`.
pub fn job_pod_name(run: uuid::Uuid) -> String {
    format!("{JOB_PREFIX}{}", run.simple())
}

fn is_job_ref(r: &str) -> bool {
    r.strip_prefix(JOB_PREFIX).is_some_and(|h| {
        h.len() == 32
            && h.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

fn job_labels(run: &RunPlanRow, instance: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("app".to_string(), APP_LABEL.to_string()),
        ("managed-by".to_string(), "egret".to_string()),
        (LABEL_ROLE.to_string(), ROLE_JOB.to_string()),
        (LABEL_RUN.to_string(), run.id.to_string()),
        (LABEL_INSTANCE.to_string(), instance_label(instance)),
    ])
}

/// The job pod. Pure (unit-tested without a cluster). No Secret, no PVC, no ports, no service
/// account token; one container as uid 1000 that only sleeps. Both containers run the image for
/// `run.dbt_version`; a minor without a configured image is refused.
pub fn build_job_pod(run: &RunPlanRow, cfg: &K8sDbtConfig) -> Result<Pod, String> {
    let image = cfg
        .image_for(&run.dbt_version)
        .ok_or_else(|| egret_config::DbtPodConfig::unavailable_error(&run.dbt_version))?;
    let resources = || ResourceRequirements {
        requests: Some(BTreeMap::from([
            ("cpu".to_string(), Quantity(cfg.cpu_request.clone())),
            ("memory".to_string(), Quantity(cfg.mem_request.clone())),
        ])),
        limits: Some(BTreeMap::from([
            ("cpu".to_string(), Quantity(cfg.cpu_limit.clone())),
            ("memory".to_string(), Quantity(cfg.mem_limit.clone())),
        ])),
        claims: None,
    };
    let container = Container {
        name: DBT.to_string(),
        image: Some(image.to_string()),
        image_pull_policy: Some(cfg.image_pull_policy.clone()),
        // Keeps the image's tini ENTRYPOINT; replaces its CMD (the session server).
        args: Some(["sleep", "infinity"].map(str::to_string).to_vec()),
        env: Some(vec![
            plain("EGRET_JOB_WORK", WORK_DIR),
            plain("EGRET_GITD_SOCKET", &format!("{GATE_RUN_DIR}/gitd.sock")),
            plain("EGRET_GITD_MIRROR", GATE_MIRROR_DIR),
        ]),
        resources: Some(resources()),
        security_context: Some(container_security(None)),
        volume_mounts: Some(vec![
            mount("work", WORK_DIR, false),
            mount("home", "/home/egret", false),
            mount("tmp", "/tmp", false),
            // The gate's socket (group 1000 only) and its mirrors, read-only: dbt clones from them.
            mount("gate-run", GATE_RUN_DIR, false),
            mount("gate-mirror", GATE_MIRROR_DIR, true),
        ]),
        ..Default::default()
    };
    // Credential and token holder: same image, its own uid. Nothing secret is given to it at
    // start (no env var, no Secret): egret hands it the credential and, per step, the token by
    // exec on stdin. It mounts neither /work nor dbt's home or tmp.
    let gate = Container {
        name: GATE.to_string(),
        image: Some(image.to_string()),
        image_pull_policy: Some(cfg.image_pull_policy.clone()),
        args: Some(
            ["python", "-m", "egret_dbt_server.job_gate", "serve"]
                .map(str::to_string)
                .to_vec(),
        ),
        env: Some(vec![
            plain("EGRET_GITD_PORT", CTL_PORT),
            plain("EGRET_ENGINE_PROXY_PORT", &PROXY_PORT.to_string()),
            plain("EGRET_GITD_SOCKET", &format!("{GATE_RUN_DIR}/gitd.sock")),
            plain("EGRET_GITD_MIRROR", GATE_MIRROR_DIR),
            plain("EGRET_GATE_CTL", GATE_CTL_DIR),
            plain("EGRET_GATE_WORK", "/tmp"),
        ]),
        resources: Some(resources()),
        readiness_probe: Some(Probe {
            exec: Some(ExecAction {
                command: Some(
                    ["python", "-m", "egret_dbt_server.job_gate", "ctl", "ping"]
                        .map(str::to_string)
                        .to_vec(),
                ),
            }),
            initial_delay_seconds: Some(1),
            period_seconds: Some(2),
            timeout_seconds: Some(5),
            failure_threshold: Some(15),
            ..Default::default()
        }),
        security_context: Some(container_security(Some(GITD_UID))),
        volume_mounts: Some(vec![
            mount("gate-tmp", "/tmp", false),
            mount("gate-run", GATE_RUN_DIR, false),
            mount("gate-mirror", GATE_MIRROR_DIR, false),
            mount("gate-ctl", GATE_CTL_DIR, false),
        ]),
        ..Default::default()
    };
    Ok(Pod {
        metadata: ObjectMeta {
            name: Some(job_pod_name(run.id)),
            namespace: Some(cfg.namespace.clone()),
            labels: Some(job_labels(run, &cfg.instance_id)),
            annotations: Some(BTreeMap::from([(
                ANN_PRINCIPAL.to_string(),
                run.run_as_principal.clone(),
            )])),
            ..Default::default()
        },
        spec: Some(PodSpec {
            restart_policy: Some("Never".to_string()),
            termination_grace_period_seconds: Some(5),
            // The kubelet's own backstop if egret dies mid-run; egret's timeout fires first. A WAP
            // build copies history tables for one limit and builds for another after it.
            active_deadline_seconds: Some(
                i64::from(run.timeout_s.max(1))
                    + i64::from(run.copy_timeout_s.max(0))
                    + DEADLINE_MARGIN_S,
            ),
            // The chart's empty service account, and no token mounted either way.
            service_account_name: cfg.service_account.clone(),
            automount_service_account_token: Some(false),
            enable_service_links: Some(false),
            image_pull_secrets: cfg
                .pull_secret
                .as_ref()
                .map(|n| vec![LocalObjectReference { name: n.clone() }]),
            security_context: Some(pod_security()),
            containers: vec![container, gate],
            volumes: Some(vec![
                empty_dir("work", "4Gi"),
                empty_dir("home", "256Mi"),
                empty_dir("tmp", "1Gi"),
                empty_dir("gate-tmp", "512Mi"),
                empty_dir("gate-run", "1Mi"),
                empty_dir("gate-mirror", "2Gi"),
                // Only the gate mounts it: the control token its own `ctl` reads.
                empty_dir("gate-ctl", "1Mi"),
            ]),
            ..Default::default()
        }),
        status: None,
    })
}

fn is_job_pod(meta: &ObjectMeta, instance: &str) -> bool {
    let (Some(name), Some(l)) = (meta.name.as_deref(), meta.labels.as_ref()) else {
        return false;
    };
    is_job_ref(name)
        && l.get("app").map(String::as_str) == Some(APP_LABEL)
        && l.get("managed-by").map(String::as_str) == Some("egret")
        && l.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_JOB)
        && l.get(LABEL_INSTANCE).map(String::as_str) == Some(instance_label(instance).as_str())
}

/// The names of this install's job pods that are old enough to be orphans. Pure.
pub fn listable_pods(pods: &[Pod], instance: &str, min_age: Duration) -> Vec<String> {
    let now = Utc::now();
    pods.iter()
        .filter(|p| is_job_pod(&p.metadata, instance))
        .filter(|p| {
            p.metadata
                .creation_timestamp
                .as_ref()
                .and_then(|t| (now - t.0).to_std().ok())
                .is_some_and(|age| age >= min_age)
        })
        .filter_map(|p| p.metadata.name.clone())
        .collect()
}

fn selector(instance: &str) -> String {
    format!(
        "app={APP_LABEL},managed-by=egret,{LABEL_ROLE}={ROLE_JOB},{LABEL_INSTANCE}={}",
        instance_label(instance)
    )
}

/// What the executor needs from the cluster.
#[async_trait]
pub trait Cluster: Send + Sync {
    async fn create_pod(&self, pod: &Pod) -> Result<(), String>;
    async fn get_pod(&self, name: &str) -> Result<Option<Pod>, String>;
    async fn list_pods(&self, selector: &str) -> Result<Vec<Pod>, String>;
    /// Idempotent: an absent pod is success.
    async fn delete_pod(&self, name: &str) -> Result<(), String>;
    /// Run `argv` in the pod with `stdin`; stdout and stderr chunks go to `out`. Returns the exit
    /// code.
    ///
    /// `container` is `dbt` (the job's own commands) or `gate` (hands over secrets; see `GATE`).
    async fn exec(
        &self,
        pod: &str,
        container: &str,
        argv: Vec<String>,
        stdin: Vec<u8>,
        out: mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<i32, String>;
}

pub struct KubernetesJobExecutor {
    cluster: Arc<dyn Cluster>,
    grants: Arc<dyn GitGrants>,
    cfg: K8sDbtConfig,
    cancelled: Mutex<HashSet<String>>,
    /// Pods with a step that has not ended: also one whose future was dropped, or whose exec was
    /// lost, so that `stop` interrupts what may still run there.
    stepping: Mutex<HashSet<String>>,
    /// The interrupts under way, by pod: the channel closes when dbt is gone (or the call gave up).
    interrupts: Mutex<HashMap<String, watch::Receiver<()>>>,
    /// Set by `shutdown`: no step starts or reports after it.
    stopping: AtomicBool,
    /// Pods whose `start()` has not returned: their `pod_ref` is not saved yet, so the reaper
    /// must not see them (a slow image pull or a big clone outlasts `ORPHAN_AFTER`).
    starting: Arc<Mutex<HashSet<String>>>,
    poll: Duration,
    grace: Duration,
}

fn job_argv(mode: &str, extra: &[&str]) -> Vec<String> {
    ["python", "-m", "egret_dbt_server.job", mode]
        .into_iter()
        .chain(extra.iter().copied())
        .map(str::to_string)
        .collect()
}

/// The lines of a log stream as `(level, message)`: the wrapper writes `{"level","message"}` JSON,
/// anything else is an info line. Bounded per line.
fn parse_log(line: &str) -> LogLine {
    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(line) {
        if let Some(msg) = m.get("message").and_then(Value::as_str) {
            let level = m
                .get("level")
                .and_then(Value::as_str)
                .filter(|l| matches!(*l, "debug" | "info" | "warn" | "error"))
                .unwrap_or("info");
            return (level.to_string(), cut(msg));
        }
    }
    ("info".to_string(), cut(line))
}

/// The engine connection split for the two containers: what the gate needs to reach the engine
/// (with the token and the trust settings), and what dbt gets (the gate's local proxy, no token).
/// `None` when the connection lacks a token or a host.
fn split_engine(engine: &Value) -> Option<(Value, Value)> {
    let o = engine.as_object()?;
    o.get("token")?.as_str().filter(|t| !t.is_empty())?;
    o.get("host")?.as_str()?;
    o.get("port")?.as_u64()?;
    let to_gate: Value = o
        .iter()
        .filter(|(k, _)| {
            matches!(
                k.as_str(),
                "host" | "port" | "http_scheme" | "token" | "tls_cert" | "verify"
            )
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let mut to_dbt: serde_json::Map<String, Value> = o
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "token" | "tls_cert" | "verify"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    to_dbt.insert("host".into(), json!(PROXY_HOST));
    to_dbt.insert("port".into(), json!(PROXY_PORT));
    to_dbt.insert("http_scheme".into(), json!("http"));
    Some((to_gate, Value::Object(to_dbt)))
}

/// A StarRocks engine connection egret can hand to dbt: host, MySQL port and a token.
fn direct_engine_ok(engine: &Value) -> bool {
    let tok = engine.get("token").and_then(Value::as_str);
    engine.get("host").and_then(Value::as_str).is_some()
        && engine.get("port").and_then(Value::as_u64).is_some()
        && tok.is_some_and(|t| !t.is_empty())
}

fn cut(s: &str) -> String {
    let mut end = s.len().min(MAX_LOG_LINE);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

impl KubernetesJobExecutor {
    pub fn new(cluster: Arc<dyn Cluster>, grants: Arc<dyn GitGrants>, cfg: K8sDbtConfig) -> Self {
        Self {
            cluster,
            grants,
            cfg,
            cancelled: Default::default(),
            stepping: Default::default(),
            interrupts: Default::default(),
            stopping: AtomicBool::new(false),
            starting: Default::default(),
            poll: Duration::from_secs(1),
            grace: STEP_GRACE,
        }
    }

    #[cfg(test)]
    fn with_timing(mut self, poll: Duration, grace: Duration) -> Self {
        self.poll = poll;
        self.grace = grace;
        self
    }

    fn was_cancelled(&self, pod: &str) -> bool {
        self.cancelled.lock().expect("cancelled").contains(pod)
    }

    /// SIGINT to the dbt of the pod's running step (`job.py interrupt`), so that it cancels its
    /// warehouse queries; deleting a pod is a SIGKILL. Runs on its own task: the receiver says
    /// when it is done. One at a time per pod.
    fn interrupt(&self, pod: &str) -> watch::Receiver<()> {
        let mut interrupts = self.interrupts.lock().expect("interrupts");
        interrupts.retain(|_, done| done.has_changed().is_ok());
        if let Some(done) = interrupts.get(pod) {
            return done.clone();
        }
        let (tx, rx) = watch::channel(());
        let (cluster, pod_ref) = (self.cluster.clone(), pod.to_string());
        tokio::spawn(async move {
            let (out, _out) = mpsc::unbounded_channel();
            let call = cluster.exec(&pod_ref, DBT, job_argv("interrupt", &[]), Vec::new(), out);
            // A pod that is gone or does not answer has nothing left to save: it is deleted.
            let _ = tokio::time::timeout(INTERRUPT_TIMEOUT, call).await;
            drop(tx);
        });
        interrupts.insert(pod.to_string(), rx.clone());
        rx
    }

    /// The interrupt already under way for the pod, if any.
    fn interrupting(&self, pod: &str) -> Option<watch::Receiver<()>> {
        let interrupts = self.interrupts.lock().expect("interrupts");
        interrupts
            .get(pod)
            .filter(|done| done.has_changed().is_ok())
            .cloned()
    }

    fn has_step(&self, pod: &str) -> bool {
        self.stepping.lock().expect("stepping").contains(pod)
    }

    /// Wait for the pod to run; delete it and fail when it cannot.
    async fn wait_running(&self, name: &str) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + self.cfg.start_timeout;
        loop {
            match self.cluster.get_pod(name).await? {
                Some(p) => {
                    let phase = p.status.as_ref().and_then(|s| s.phase.as_deref());
                    // Ready, not just Running: the gate's probe passes once it can take a secret.
                    let ready = p
                        .status
                        .as_ref()
                        .and_then(|s| s.conditions.as_ref())
                        .is_some_and(|c| {
                            c.iter().any(|c| c.type_ == "Ready" && c.status == "True")
                        });
                    match phase {
                        Some("Running") if ready => return Ok(()),
                        Some("Failed" | "Succeeded") => {
                            return Err("the job pod stopped before it started".into())
                        }
                        _ => {}
                    }
                }
                None => return Err("the job pod disappeared".into()),
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("the job pod did not start in time".into());
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    /// One control call inside the gate (`job_gate ctl <what>`), the body on stdin. Returns the
    /// gate's answer when it succeeded; the error never carries the body.
    async fn gate(&self, pod: &str, what: &str, body: Vec<u8>) -> Result<Value, String> {
        let argv = ["python", "-m", "egret_dbt_server.job_gate", "ctl", what]
            .map(str::to_string)
            .to_vec();
        let (code, out, _) = self
            .exec_collect(pod, GATE, argv, body, 4096)
            .await
            .map_err(|_| "the job pod could not be reached".to_string())?;
        if code != 0 {
            return Err("the job pod's gate refused the request".into());
        }
        serde_json::from_slice(&out).map_err(|_| "the job pod's gate answered badly".to_string())
    }

    /// An exec whose whole output is collected, at most `max` bytes (`overflow` when more).
    async fn exec_collect(
        &self,
        pod: &str,
        container: &str,
        argv: Vec<String>,
        stdin: Vec<u8>,
        max: usize,
    ) -> Result<(i32, Vec<u8>, bool), String> {
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let collect = tokio::spawn(async move {
            let (mut buf, mut over) = (Vec::new(), false);
            while let Some(chunk) = rx.recv().await {
                if buf.len() + chunk.len() > max {
                    over = true;
                    let room = max.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..room]);
                } else if !over {
                    buf.extend_from_slice(&chunk);
                }
            }
            (buf, over)
        });
        let code = self.cluster.exec(pod, container, argv, stdin, tx).await;
        let (buf, over) = collect.await.map_err(|_| "exec output lost".to_string())?;
        Ok((code?, buf, over))
    }
}

#[async_trait]
impl JobExecutor for KubernetesJobExecutor {
    fn planned_pod_ref(&self, run: &RunPlanRow) -> Option<String> {
        Some(job_pod_name(run.id))
    }

    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> Result<Started, String> {
        let pod = build_job_pod(run, &self.cfg)?;
        let name = job_pod_name(run.id);
        // Until this function returns, the run has no `pod_ref`: hide the pod from `pods()`.
        let _starting = Starting::new(&self.starting, &name);
        self.cluster
            .create_pod(&pod)
            .await
            .map_err(|_| "the job pod could not be created".to_string())?;
        let r = async {
            self.wait_running(&name).await?;
            // The credential (if the project has one) goes to the gate on stdin; dbt's container
            // gets the opaque handle only.
            let body = self.grants.grant(run).await?;
            let handle = self
                .gate(&name, "grant", body.to_string().into_bytes())
                .await?
                .get("grant")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| "the job pod's gate sent no grant".to_string())?;
            // The environment's variables, then its secrets as `DBT_ENV_SECRET_<NAME>`.
            let mut env = run.env_vars.as_object().cloned().unwrap_or_default();
            for (k, v) in run.secret_values.iter() {
                env.insert(format!("DBT_ENV_SECRET_{k}"), json!(v));
            }
            let req = json!({
                "grant": handle,
                "git_ref": git_ref,
                "default_branch": run.default_branch,
                "subdirectory": run.subdirectory,
                "env": env,
            });
            let (code, out, _) = self
                .exec_collect(
                    &name,
                    DBT,
                    job_argv("checkout", &[]),
                    req.to_string().into_bytes(),
                    64 * 1024,
                )
                .await?;
            let text = String::from_utf8_lossy(&out);
            if code != 0 {
                // The job's own error line (already scrubbed and bounded there) says why: a
                // timeout, a refused ref... Anything else is the generic message.
                let why = text
                    .lines()
                    .map(parse_log)
                    .filter(|(level, m)| {
                        level == "error" && m.starts_with("the repository could not be checked out")
                    })
                    .map(|(_, m)| m)
                    .next_back();
                return Err(
                    why.unwrap_or_else(|| "the repository could not be checked out".to_string())
                );
            }
            text.lines()
                .find_map(|l| l.strip_prefix("SHA "))
                .map(str::trim)
                .filter(|s| s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()))
                .map(str::to_string)
                .ok_or_else(|| "the repository could not be checked out".to_string())
        }
        .await;
        match r {
            Ok(git_sha) => Ok(Started {
                pod_ref: name,
                git_sha,
            }),
            Err(e) => {
                // Nothing of a run that never started is kept.
                let _ = self.cluster.delete_pod(&name).await;
                Err(e)
            }
        }
    }

    /// Not supported: the job pod runs dbt for a user, behind a gate that holds the engine token
    /// out of reach of dbt's uid. A shell of the project's choosing there would need its own
    /// sandbox (a second uid, no token, no egress). Until that exists the check fails, with a
    /// code the screen can show; it is never run in the pod and never passes unrun.
    async fn run_custom(
        &self,
        _pod_ref: &str,
        _run: &str,
        _engine: &Value,
        _timeout: Duration,
        _logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        StepEnd::Failed(egret_dbt::CUSTOM_CHECKS_UNSUPPORTED.into())
    }

    async fn run_step(
        &self,
        pod_ref: &str,
        _index: usize,
        command: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        if !is_job_ref(pod_ref) {
            return StepEnd::Failed("unknown run".into());
        }
        if self.stopping.load(Ordering::SeqCst) {
            // The run stays `running` for the reaper.
            std::future::pending::<()>().await;
        }
        // The token goes to the gate (its own uid), on stdin, and dbt is pointed at the gate's
        // proxy without one: nothing dbt's uid can read holds it.
        // StarRocks (G7a, D1) speaks the MySQL protocol, which the gate's HTTP proxy cannot carry:
        // dbt gets the engine with the token on this step's stdin (not argv, not the pod spec),
        // and the job writes it to a private file that is removed when the step ends.
        let direct = engine.get("adapter").and_then(Value::as_str) == Some("starrocks");
        let to_dbt = if direct {
            if !direct_engine_ok(engine) {
                return StepEnd::Failed("the engine connection is incomplete".into());
            }
            engine.clone()
        } else {
            let Some((to_gate, to_dbt)) = split_engine(engine) else {
                return StepEnd::Failed("the engine connection is incomplete".into());
            };
            if self
                .gate(pod_ref, "engine", to_gate.to_string().into_bytes())
                .await
                .is_err()
            {
                return StepEnd::Failed("the engine proxy could not be configured".into());
            }
            to_dbt
        };
        let stdin = json!({
            "command": command,
            "engine": to_dbt,
            "timeout_s": timeout.as_secs().max(1),
        })
        .to_string()
        .into_bytes();
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let pump = tokio::spawn(async move {
            let mut pending: Vec<u8> = Vec::new();
            while let Some(chunk) = rx.recv().await {
                pending.extend_from_slice(&chunk);
                while let Some(i) = pending.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=i).collect();
                    let line = String::from_utf8_lossy(&line);
                    let line = line.trim_end_matches(['\r', '\n']);
                    if !line.is_empty() {
                        let _ = logs.send(parse_log(line));
                    }
                }
                if pending.len() > MAX_LOG_LINE * 4 {
                    pending.clear(); // a line with no end: drop it rather than grow
                }
            }
            if !pending.is_empty() {
                let _ = logs.send(parse_log(&String::from_utf8_lossy(&pending)));
            }
        });
        self.stepping
            .lock()
            .expect("stepping")
            .insert(pod_ref.to_string());
        let exec = self
            .cluster
            .exec(pod_ref, DBT, job_argv("step", &[]), stdin, tx);
        let end = tokio::select! {
            r = exec => {
                // Only an exec that ended says dbt is gone: the others are interrupted later.
                if r.is_ok() {
                    self.stepping.lock().expect("stepping").remove(pod_ref);
                }
                match r {
                    Ok(0) => StepEnd::Success,
                    Ok(124) => StepEnd::TimedOut,
                    Ok(code) => StepEnd::Failed(format!("dbt exited with status {code}")),
                    Err(_) => StepEnd::Failed("the job pod could not be reached".into()),
                }
            }
            // The pod enforces the timeout itself; this is for a pod that stopped answering.
            _ = tokio::time::sleep(timeout + self.grace) => StepEnd::TimedOut,
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), pump).await;
        // The token does not outlive the step (the pod may be gone: the error is not interesting).
        if !direct {
            let _ = self.gate(pod_ref, "clear", Vec::new()).await;
        }
        if self.stopping.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        match end {
            _ if self.was_cancelled(pod_ref) => StepEnd::Cancelled,
            StepEnd::TimedOut => {
                // A timeout kills the pod: nothing dbt started may outlive the step.
                self.stop(pod_ref).await;
                StepEnd::TimedOut
            }
            other => other,
        }
    }

    async fn artifact(&self, pod_ref: &str, name: &str) -> Option<Vec<u8>> {
        if !is_job_ref(pod_ref) || !ARTIFACT_NAMES.contains(&name) {
            return None;
        }
        let max = MAX_ARTIFACT_BYTES as usize;
        let (code, bytes, over) = self
            .exec_collect(pod_ref, DBT, job_argv("artifact", &[name]), Vec::new(), max)
            .await
            .ok()?;
        (code == 0 && !over).then_some(bytes)
    }

    async fn put_state(&self, pod_ref: &str, manifest: &[u8]) -> Result<String, String> {
        if !is_job_ref(pod_ref) {
            return Err("unknown run".into());
        }
        if manifest.len() > MAX_STATE_BYTES {
            return Err("the deferral state is too large".into());
        }
        let (code, out, _) = self
            .exec_collect(
                pod_ref,
                DBT,
                job_argv("put-state", &[]),
                manifest.to_vec(),
                4096,
            )
            .await
            .map_err(|_| "the deferral state could not be staged".to_string())?;
        let dir = String::from_utf8_lossy(&out).trim().to_string();
        if code == 0 && dir == STATE_DIR {
            Ok(dir)
        } else {
            Err("the deferral state could not be staged".into())
        }
    }

    async fn abandon(&self, run: &RunPlanRow) {
        self.stop(&job_pod_name(run.id)).await;
    }

    async fn cancel(&self, pod_ref: &str) {
        if !is_job_ref(pod_ref) {
            return;
        }
        self.cancelled
            .lock()
            .expect("cancelled")
            .insert(pod_ref.to_string());
        // The step may run on another replica, so the pod is asked either way. The caller does
        // not wait: the pod goes once dbt has cancelled its queries.
        let mut done = self.interrupt(pod_ref);
        let (cluster, pod_ref) = (self.cluster.clone(), pod_ref.to_string());
        tokio::spawn(async move {
            let _ = done.changed().await;
            let _ = cluster.delete_pod(&pod_ref).await;
        });
    }

    async fn stop(&self, pod_ref: &str) {
        // Only ever a job pod of ours: a session pod name (`dbt-s-…`) is not deleted from here.
        if !is_job_ref(pod_ref) {
            return;
        }
        let running = self
            .interrupting(pod_ref)
            .or_else(|| self.has_step(pod_ref).then(|| self.interrupt(pod_ref)));
        if let Some(mut done) = running {
            let _ = done.changed().await;
        }
        self.stepping.lock().expect("stepping").remove(pod_ref);
        self.cancelled.lock().expect("cancelled").remove(pod_ref);
        let _ = self.cluster.delete_pod(pod_ref).await;
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    async fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let pods: Vec<String> = self
            .stepping
            .lock()
            .expect("stepping")
            .iter()
            .cloned()
            .collect();
        let interrupts: Vec<_> = pods.iter().map(|p| self.interrupt(p)).collect();
        for mut done in interrupts {
            let _ = done.changed().await;
        }
    }

    async fn pods(&self) -> Vec<String> {
        match self
            .cluster
            .list_pods(&selector(&self.cfg.instance_id))
            .await
        {
            Ok(pods) => {
                let starting = self.starting.lock().expect("starting");
                listable_pods(&pods, &self.cfg.instance_id, ORPHAN_AFTER)
                    .into_iter()
                    .filter(|n| !starting.contains(n))
                    .collect()
            }
            Err(_) => Vec::new(),
        }
    }

    async fn ended_pods(&self) -> Vec<String> {
        // A driver gives up on a pod that has not started after `start_timeout` and deletes it;
        // one still `Pending` well past that (nothing can schedule it) has no driver left.
        let unstarted = self.cfg.start_timeout + ORPHAN_AFTER;
        let now = Utc::now();
        match self
            .cluster
            .list_pods(&selector(&self.cfg.instance_id))
            .await
        {
            // The kubelet ends a pod at its `activeDeadlineSeconds`: `Failed`.
            Ok(pods) => pods
                .into_iter()
                .filter(|p| is_job_pod(&p.metadata, &self.cfg.instance_id))
                .filter(
                    |p| match p.status.as_ref().and_then(|s| s.phase.as_deref()) {
                        Some("Succeeded" | "Failed") => true,
                        Some("Pending") => p
                            .metadata
                            .creation_timestamp
                            .as_ref()
                            .and_then(|t| (now - t.0).to_std().ok())
                            .is_some_and(|age| age >= unstarted),
                        _ => false,
                    },
                )
                .filter_map(|p| p.metadata.name)
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// The `kube` implementation. Needs a cluster; not exercised by the unit tests.
pub struct KubeCluster {
    client: kube::Client,
    namespace: String,
}

impl KubeCluster {
    pub fn new(client: kube::Client, namespace: String) -> Self {
        Self { client, namespace }
    }

    fn api(&self) -> Api<Pod> {
        Api::namespaced(self.client.clone(), &self.namespace)
    }
}

#[async_trait]
impl Cluster for KubeCluster {
    async fn create_pod(&self, pod: &Pod) -> Result<(), String> {
        self.api()
            .create(&PostParams::default(), pod)
            .await
            .map(|_| ())
            .map_err(|e| crate::dbt_pod_k8s::api_err("create the job pod", e))
    }

    async fn get_pod(&self, name: &str) -> Result<Option<Pod>, String> {
        match self.api().get(name).await {
            Ok(p) => Ok(Some(p)),
            Err(e) if crate::dbt_pod_k8s::is_status(&e, 404) => Ok(None),
            Err(e) => Err(crate::dbt_pod_k8s::api_err("read the job pod", e)),
        }
    }

    async fn list_pods(&self, selector: &str) -> Result<Vec<Pod>, String> {
        self.api()
            .list(&ListParams::default().labels(selector))
            .await
            .map(|l| l.items)
            .map_err(|e| crate::dbt_pod_k8s::api_err("list the job pods", e))
    }

    async fn delete_pod(&self, name: &str) -> Result<(), String> {
        let dp = DeleteParams {
            grace_period_seconds: Some(0),
            ..Default::default()
        };
        match self.api().delete(name, &dp).await {
            Ok(_) => Ok(()),
            Err(e) if crate::dbt_pod_k8s::is_status(&e, 404) => Ok(()),
            Err(e) => Err(crate::dbt_pod_k8s::api_err("delete the job pod", e)),
        }
    }

    async fn exec(
        &self,
        pod: &str,
        container: &str,
        argv: Vec<String>,
        stdin: Vec<u8>,
        out: mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<i32, String> {
        let ap = AttachParams::default()
            .container(container)
            .stdin(true)
            .stdout(true)
            .stderr(true);
        let mut attached = self
            .api()
            .exec(pod, argv, &ap)
            .await
            .map_err(|e| crate::dbt_pod_k8s::api_err("exec in the job pod", e))?;
        let mut sin = attached.stdin().ok_or("no stdin")?;
        let mut sout = attached.stdout().ok_or("no stdout")?;
        let mut serr = attached.stderr().ok_or("no stderr")?;
        let status = attached.take_status().ok_or("no status")?;
        let write = async move {
            sin.write_all(&stdin).await?;
            sin.shutdown().await
        };
        let read = |mut r: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
                    tx: mpsc::UnboundedSender<Vec<u8>>| async move {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match r.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        };
        let (w, _, _, st) = tokio::join!(
            write,
            read(Box::new(&mut sout), out.clone()),
            read(Box::new(&mut serr), out),
            status
        );
        let _ = attached.join().await;
        w.map_err(|_| "exec stdin failed".to_string())?;
        Ok(exit_code(st))
    }
}

/// The exit code in an exec's final `Status` (`Success` is 0; a failure carries `ExitCode`).
fn exit_code(st: Option<k8s_openapi::apimachinery::pkg::apis::meta::v1::Status>) -> i32 {
    let Some(st) = st else { return -1 };
    if st.status.as_deref() == Some("Success") {
        return 0;
    }
    st.details
        .and_then(|d| d.causes)
        .and_then(|cs| {
            cs.into_iter()
                .find(|c| c.reason.as_deref() == Some("ExitCode"))
                .and_then(|c| c.message)
        })
        .and_then(|m| m.parse().ok())
        .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_starrocks_connection_needs_host_port_and_token() {
        let ok = json!({"adapter": "starrocks", "host": "fe", "port": 9030, "token": "t"});
        assert!(direct_engine_ok(&ok));
        for k in ["host", "port", "token"] {
            let mut bad = ok.clone();
            bad.as_object_mut().unwrap().remove(k);
            assert!(!direct_engine_ok(&bad), "{k}");
        }
        let mut empty = ok.clone();
        empty["token"] = "".into();
        assert!(!direct_engine_ok(&empty));
    }

    use super::*;
    use k8s_openapi::api::core::v1::PodStatus;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Exec = (String, Vec<String>, Vec<u8>);

    #[derive(Default)]
    struct Fake {
        created: Mutex<Vec<Pod>>,
        deleted: Mutex<Vec<String>>,
        execs: Mutex<Vec<Exec>>,
        listed: Mutex<Vec<Pod>>,
        /// mode -> (exit code, output)
        replies: Mutex<HashMap<String, (i32, Vec<u8>)>>,
        hang_step: AtomicBool,
        /// an `interrupt` exec does not answer while this is set
        hold_interrupt: AtomicBool,
        /// dbt ends a hanging step when it was interrupted
        int_ends_step: AtomicBool,
        interrupted: AtomicBool,
        phase: Mutex<Option<String>>,
        /// the grant body egret asks the gate to register
        grant_error: Mutex<Option<String>>,
    }

    #[async_trait]
    impl GitGrants for Fake {
        async fn grant(&self, run: &RunPlanRow) -> Result<Value, String> {
            if let Some(e) = self.grant_error.lock().unwrap().clone() {
                return Err(e);
            }
            Ok(
                json!({"url": run.repo_url, "default_branch": run.default_branch,
                      "credential": {"kind":"basic","username":"u","password":grant_secret()},
                      "pin": {"ip":"203.0.113.9","host":"git.example","port":443,"ssh":false}}),
            )
        }
    }

    /// Built at run time: a literal here reads as a credential to the secret scanner.
    fn grant_secret() -> String {
        ["fake", "git", "pat", "for", "tests"].join("-")
    }

    impl Fake {
        fn reply(&self, mode: &str, code: i32, out: &[u8]) {
            self.replies
                .lock()
                .unwrap()
                .insert(mode.to_string(), (code, out.to_vec()));
        }
        fn deleted(&self) -> Vec<String> {
            self.deleted.lock().unwrap().clone()
        }
        fn execs_of(&self, mode: &str) -> Vec<Exec> {
            self.execs
                .lock()
                .unwrap()
                .iter()
                .filter(|e| mode_of(&e.1) == mode)
                .cloned()
                .collect()
        }
    }

    /// `step`, `checkout`... for the job's own execs; `ctl:grant`, `ctl:engine`... for the gate's.
    fn mode_of(argv: &[String]) -> String {
        match argv.get(3).map(String::as_str) {
            Some("ctl") => format!("ctl:{}", argv.get(4).cloned().unwrap_or_default()),
            other => other.unwrap_or_default().to_string(),
        }
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[async_trait]
    impl Cluster for Fake {
        async fn create_pod(&self, pod: &Pod) -> Result<(), String> {
            self.created.lock().unwrap().push(pod.clone());
            Ok(())
        }
        async fn get_pod(&self, name: &str) -> Result<Option<Pod>, String> {
            if self.deleted.lock().unwrap().iter().any(|d| d == name) {
                return Ok(None);
            }
            let phase = self
                .phase
                .lock()
                .unwrap()
                .clone()
                .unwrap_or("Running".into());
            Ok(self
                .created
                .lock()
                .unwrap()
                .iter()
                .find(|p| p.metadata.name.as_deref() == Some(name))
                .cloned()
                .map(|mut p| {
                    p.status = Some(PodStatus {
                        phase: Some(phase),
                        conditions: Some(vec![k8s_openapi::api::core::v1::PodCondition {
                            type_: "Ready".into(),
                            status: "True".into(),
                            ..Default::default()
                        }]),
                        ..Default::default()
                    });
                    p
                }))
        }
        async fn list_pods(&self, _selector: &str) -> Result<Vec<Pod>, String> {
            // A real API server filters by the selector; the fake returns everything so the
            // executor's own checks are what the tests exercise.
            Ok(self.listed.lock().unwrap().clone())
        }
        async fn delete_pod(&self, name: &str) -> Result<(), String> {
            self.deleted.lock().unwrap().push(name.to_string());
            Ok(())
        }
        async fn exec(
            &self,
            pod: &str,
            container: &str,
            argv: Vec<String>,
            stdin: Vec<u8>,
            out: mpsc::UnboundedSender<Vec<u8>>,
        ) -> Result<i32, String> {
            let mode = mode_of(&argv);
            // A gate call only goes to the gate; a job command only to dbt.
            assert_eq!(
                mode.starts_with("ctl:"),
                container == GATE,
                "{mode} in {container}"
            );
            self.execs
                .lock()
                .unwrap()
                .push((pod.to_string(), argv, stdin));
            if mode == "step" && self.hang_step.load(Ordering::SeqCst) {
                // dbt that never ends; deleting the pod ends the exec with an error
                loop {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    if self.deleted.lock().unwrap().iter().any(|d| d == pod) {
                        return Err("pod deleted".into());
                    }
                    if self.int_ends_step.load(Ordering::SeqCst)
                        && self.interrupted.load(Ordering::SeqCst)
                    {
                        return Ok(130);
                    }
                }
            }
            if mode == "interrupt" {
                while self.hold_interrupt.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                self.interrupted.store(true, Ordering::SeqCst);
                return Ok(0);
            }
            let defaults: (i32, Vec<u8>) = match mode.as_str() {
                "checkout" => (0, format!("SHA {SHA}\n").into_bytes()),
                "step" => (
                    0,
                    b"{\"level\":\"info\",\"message\":\"1 of 1 OK\"}\nplain line\n".to_vec(),
                ),
                "put-state" => (0, format!("{STATE_DIR}\n").into_bytes()),
                "ctl:grant" => (0, b"{\"grant\":\"h-1\"}\n".to_vec()),
                "ctl:engine" | "ctl:clear" => (0, b"{\"ok\":true}\n".to_vec()),
                _ => (3, Vec::new()),
            };
            let (code, bytes) = self
                .replies
                .lock()
                .unwrap()
                .get(&mode)
                .cloned()
                .unwrap_or(defaults);
            let _ = out.send(bytes);
            Ok(code)
        }
    }

    fn cfg() -> K8sDbtConfig {
        K8sDbtConfig {
            namespace: "egret-dbt".into(),
            image: "ghcr.io/egret-data/egret-dbt:1".into(),
            image_1_11: None,
            image_1_12: None,
            image_pull_policy: "IfNotPresent".into(),
            pull_secret: Some("regcred".into()),
            cpu_request: "250m".into(),
            mem_request: "512Mi".into(),
            cpu_limit: "1".into(),
            mem_limit: "2Gi".into(),
            storage_class: None,
            pvc_size: "5Gi".into(),
            known_hosts_configmap: None,
            instance_id: "egret-a".into(),
            start_timeout: Duration::from_secs(2),
            service_account: Some("egret-dbt-job".into()),
        }
    }

    fn run() -> RunPlanRow {
        RunPlanRow {
            id: uuid::Uuid::new_v4(),
            project_id: uuid::Uuid::new_v4(),
            workspace_id: uuid::Uuid::new_v4(),
            job_id: Some(uuid::Uuid::new_v4()),
            freshness: false,
            environment_id: uuid::Uuid::new_v4(),
            release_id: None,
            pinned_sha: None,
            git_ref: None,
            steps: vec!["build".into()],
            timeout_s: 3600,
            copy_timeout_s: 0,
            generate_docs: false,
            env_git_ref: None,
            target_catalog: "c".into(),
            target_schema: "s".into(),
            dbt_version: "1.10".into(),
            env_vars: json!({"MY_VAR": "x"}),
            secret_env: json!({}),
            secret_values: Default::default(),
            run_as_principal: "svc-nightly".into(),
            engine_database_id: uuid::Uuid::new_v4(),
            repo_url: "https://git.example/r.git".into(),
            default_branch: "main".into(),
            subdirectory: "".into(),
            defer_environment_id: None,
            defer_job_id: None,
        }
    }

    fn exec(f: &Arc<Fake>) -> KubernetesJobExecutor {
        KubernetesJobExecutor::new(f.clone(), f.clone(), cfg())
            .with_timing(Duration::from_millis(5), Duration::from_millis(50))
    }

    /// Built at run time: a literal here reads as a credential to the secret scanner.
    fn fake_token() -> String {
        ["fake", "engine", "jwt", "for", "tests"].join(".")
    }

    fn engine() -> Value {
        json!({"host":"t","port":8443,"user":"svc","catalog":"c","schema":"s",
               "http_scheme":"https","token":fake_token()})
    }

    fn old_pod(name: &str, instance: &str, age_s: i64, role: &str) -> Pod {
        let mut l = BTreeMap::from([
            ("app".to_string(), APP_LABEL.to_string()),
            ("managed-by".to_string(), "egret".to_string()),
            (LABEL_ROLE.to_string(), role.to_string()),
            (LABEL_INSTANCE.to_string(), instance_label(instance)),
        ]);
        if role == "session" {
            l.insert("egret.io/volume".into(), "abc".into());
        }
        Pod {
            metadata: ObjectMeta {
                name: Some(name.to_string()),
                labels: Some(l),
                creation_timestamp: Some(Time(Utc::now() - chrono::Duration::seconds(age_s))),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn jname(n: u128) -> String {
        format!("{JOB_PREFIX}{:032x}", n)
    }

    // ---- 1: one ephemeral pod per run, with the run-as principal ----------------------------

    /// F-C: the runner records this name in the database before `start`, so it must be the name
    /// `start` really gives the pod (and returns as its `pod_ref`).
    #[tokio::test]
    async fn the_pod_ref_is_known_before_the_pod_exists_and_is_the_one_start_returns() {
        let f = Arc::new(Fake::default());
        let a = run();
        let e = exec(&f);
        let planned = e.planned_pod_ref(&a);
        assert_eq!(planned.as_deref(), Some(job_pod_name(a.id).as_str()));
        let started = e.start(&a, "main").await.unwrap();
        assert_eq!(planned, Some(started.pod_ref));
        assert_eq!(f.created.lock().unwrap()[0].metadata.name, planned);
    }

    #[tokio::test]
    async fn a_run_gets_one_ephemeral_pod_of_its_own_and_carries_its_principal() {
        let f = Arc::new(Fake::default());
        let (a, b) = (run(), run());
        let started = exec(&f).start(&a, "main").await.unwrap();
        exec(&f).start(&b, "").await.unwrap();
        let created = f.created.lock().unwrap().clone();
        assert_eq!(created.len(), 2, "one pod per run, no shared pod");
        let pod = &created[0];
        assert_eq!(started.pod_ref, job_pod_name(a.id));
        assert_eq!(started.git_sha, SHA);
        assert_eq!(pod.metadata.name, Some(job_pod_name(a.id)));
        assert_ne!(created[0].metadata.name, created[1].metadata.name);
        let ann = pod.metadata.annotations.as_ref().unwrap();
        assert_eq!(ann[ANN_PRINCIPAL], "svc-nightly");
        let spec = pod.spec.as_ref().unwrap();
        assert_eq!(
            spec.restart_policy.as_deref(),
            Some("Never"),
            "never restarted"
        );
        assert!(
            spec.active_deadline_seconds.unwrap() > 3600,
            "kubelet backstop"
        );
        // nothing persistent: only emptyDirs, no claim
        for v in spec.volumes.as_ref().unwrap() {
            assert!(
                v.empty_dir.is_some() && v.persistent_volume_claim.is_none(),
                "{}",
                v.name
            );
        }
        // the checkout request goes to the pod of that run, not by argv
        let co = &f.execs_of("checkout")[0];
        assert_eq!(co.0, job_pod_name(a.id));
        let body: Value = serde_json::from_slice(&co.2).unwrap();
        assert_eq!(body["git_ref"], "main");
        // an opaque handle, never the url or a credential: dbt's uid is not given either
        assert_eq!(body["grant"], "h-1");
        assert!(body.get("repo_url").is_none() && body.get("credential").is_none());
        assert!(!String::from_utf8_lossy(&co.2).contains(&grant_secret()));
    }

    #[test]
    fn a_wap_pod_deadline_covers_the_copy_and_the_build_plus_the_margin() {
        let mut wap = run();
        wap.steps = vec![];
        wap.release_id = Some(uuid::Uuid::new_v4());
        wap.timeout_s = egret_dbt::WAP_LIMIT_S as i32;
        wap.copy_timeout_s = egret_dbt::WAP_LIMIT_S as i32;
        let deadline = build_job_pod(&wap, &cfg())
            .unwrap()
            .spec
            .unwrap()
            .active_deadline_seconds;
        assert_eq!(
            deadline,
            Some(egret_dbt::WAP_LIMIT_S * 2 + DEADLINE_MARGIN_S),
            "the kubelet backstop covers the copy, the build and the start margin"
        );
        let plain = run();
        let deadline = build_job_pod(&plain, &cfg())
            .unwrap()
            .spec
            .unwrap()
            .active_deadline_seconds;
        assert_eq!(
            deadline,
            Some(i64::from(plain.timeout_s) + DEADLINE_MARGIN_S),
            "an ordinary job keeps one timeout plus the margin"
        );
    }

    #[tokio::test]
    async fn a_start_that_fails_deletes_its_pod() {
        let f = Arc::new(Fake::default());
        f.reply("checkout", 2, b"");
        let r = run();
        assert!(exec(&f).start(&r, "main").await.is_err());
        assert_eq!(f.deleted(), vec![job_pod_name(r.id)]);
        // a pod that never runs is deleted too
        let f = Arc::new(Fake::default());
        *f.phase.lock().unwrap() = Some("Pending".into());
        let mut e = exec(&f);
        e.cfg.start_timeout = Duration::from_millis(30);
        let r = run();
        assert!(e.start(&r, "main").await.is_err());
        assert_eq!(f.deleted(), vec![job_pod_name(r.id)]);
        // a sha that is not a sha is refused
        let f = Arc::new(Fake::default());
        f.reply("checkout", 0, b"SHA not-a-sha\n");
        assert!(exec(&f).start(&run(), "main").await.is_err());
    }

    #[tokio::test]
    async fn a_checkout_that_times_out_says_so_in_the_start_error() {
        let f = Arc::new(Fake::default());
        f.reply(
            "checkout",
            2,
            b"{\"level\":\"error\",\"message\":\"the repository could not be checked out: git timed out after 180s\"}\n",
        );
        let e = exec(&f).start(&run(), "main").await.unwrap_err();
        assert_eq!(
            e,
            "the repository could not be checked out: git timed out after 180s"
        );
        // no message from the job: the generic one
        let f = Arc::new(Fake::default());
        f.reply("checkout", 2, b"plain noise\n");
        let e = exec(&f).start(&run(), "main").await.unwrap_err();
        assert_eq!(e, "the repository could not be checked out");
    }

    // ---- 2: the engine token is not in the cluster, only on the step's stdin ------------------

    #[tokio::test]
    async fn the_engine_token_is_never_in_the_pod_spec_or_an_argv_only_on_stdin() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let r = run();
        let s = e.start(&r, "main").await.unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(
                &s.pod_ref,
                0,
                "build",
                &engine(),
                Duration::from_secs(30),
                tx,
            )
            .await;
        assert_eq!(end, StepEnd::Success);
        let mut lines = Vec::new();
        while let Ok(l) = rx.try_recv() {
            lines.push(l);
        }
        assert_eq!(lines[0], ("info".to_string(), "1 of 1 OK".to_string()));
        assert_eq!(lines[1].1, "plain line");
        let spec_json = serde_json::to_string(&f.created.lock().unwrap().clone()).unwrap();
        assert!(!spec_json.contains(&fake_token()), "token in the pod spec");
        assert!(!spec_json.contains("secretKeyRef"), "no Secret is involved");
        for (_, argv, stdin) in f.execs.lock().unwrap().iter() {
            assert!(!argv.join(" ").contains(&fake_token()), "token in an argv");
            let _ = stdin;
        }
        let step = &f.execs_of("step")[0];
        let body: Value = serde_json::from_slice(&step.2).unwrap();
        assert_eq!(body["command"], "build");
        // dbt's request has no token and points at the gate's proxy on localhost
        assert!(body["engine"].get("token").is_none());
        assert_eq!(body["engine"]["host"], "127.0.0.1");
        assert_eq!(body["engine"]["port"], 8089);
        assert_eq!(body["engine"]["http_scheme"], "http");
        // the token reached the gate only
        let to_gate = &f.execs_of("ctl:engine")[0];
        let g: Value = serde_json::from_slice(&to_gate.2).unwrap();
        assert_eq!(g["token"], fake_token().as_str());
        assert_eq!(g["host"], "t");
        assert_eq!(
            f.execs_of("ctl:clear").len(),
            1,
            "cleared when the step ends"
        );
        // and the pod grants nothing: no service-account token, hardened, non-root
        let spec = f.created.lock().unwrap()[0].spec.clone().unwrap();
        assert_eq!(spec.automount_service_account_token, Some(false));
        assert_eq!(spec.enable_service_links, Some(false));
        let psc = spec.security_context.unwrap();
        assert_eq!(psc.run_as_non_root, Some(true));
        assert_eq!(psc.seccomp_profile.unwrap().type_, "RuntimeDefault");
        let c = &spec.containers[0];
        let sc = c.security_context.as_ref().unwrap();
        assert_eq!(sc.allow_privilege_escalation, Some(false));
        assert_eq!(sc.read_only_root_filesystem, Some(true));
        assert_eq!(
            sc.capabilities.as_ref().unwrap().drop,
            Some(vec!["ALL".into()])
        );
        assert!(c
            .env
            .as_ref()
            .unwrap()
            .iter()
            .all(|v| v.value_from.is_none()));
        assert!(c.ports.is_none(), "nothing listens in a job pod");
    }

    // ---- 3: artifacts: bounded, named, and only through the in-pod reader ---------------------

    #[tokio::test]
    async fn artifacts_are_read_by_name_through_the_pod_and_bounded() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        f.reply("artifact", 0, b"{\"a\":1}");
        assert_eq!(
            e.artifact(&pod, "manifest.json").await,
            Some(b"{\"a\":1}".to_vec())
        );
        let c = &f.execs_of("artifact")[0];
        assert_eq!(c.1[4], "manifest.json", "the name only, never a path");
        // a name that is not one of ours never reaches the pod
        for bad in [
            "../etc/passwd",
            "target/manifest.json",
            "dbt_project.yml",
            "",
        ] {
            assert!(e.artifact(&pod, bad).await.is_none(), "{bad}");
        }
        assert_eq!(f.execs_of("artifact").len(), 1);
        // the in-pod reader refusing (a link, a FIFO, too big) is exit 3: nothing is returned
        f.reply("artifact", 3, b"partial");
        assert!(e.artifact(&pod, "manifest.json").await.is_none());
        // and egret bounds what it takes in even if the pod does not
        let big = vec![b'x'; MAX_ARTIFACT_BYTES as usize + 1];
        f.reply("artifact", 0, &big);
        assert!(
            e.artifact(&pod, "run_results.json").await.is_none(),
            "over the bound"
        );
        // not a pod of ours
        assert!(e.artifact("dbt-s-abc", "manifest.json").await.is_none());
    }

    #[tokio::test]
    async fn a_custom_check_is_refused_on_the_pod_executor_and_nothing_reaches_the_pod() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_custom(
                &pod,
                "echo hi",
                &json!({"token": "t"}),
                Duration::from_secs(5),
                tx,
            )
            .await;
        match end {
            StepEnd::Failed(m) => assert!(
                m.starts_with("custom_checks_unsupported_on_executor"),
                "{m}"
            ),
            other => panic!("{other:?}"),
        }
        assert!(f.execs_of("step").is_empty(), "no exec in the pod");
    }

    // ---- 4: the reaper stops only dead runs' pods ---------------------------------------------

    #[tokio::test]
    async fn pods_lists_only_this_installs_old_job_pods() {
        let f = Arc::new(Fake::default());
        let mine = jname(1);
        *f.listed.lock().unwrap() = vec![
            old_pod(&mine, "egret-a", 300, ROLE_JOB),
            old_pod(&jname(2), "egret-a", 5, ROLE_JOB), // still being started
            old_pod(&jname(3), "egret-b", 300, ROLE_JOB), // another install's
            old_pod("dbt-s-0000", "egret-a", 300, "session"), // a session pod
            old_pod("dbt-j-nothex", "egret-a", 300, ROLE_JOB), // not a name of ours
            old_pod(&jname(4), "egret-a", 300, "session"), // a job name, not a job role
            Pod::default(),
        ];
        assert_eq!(exec(&f).pods().await, vec![mine]);
    }

    #[tokio::test]
    async fn the_reaper_never_stops_the_pod_of_a_live_run() {
        let f = Arc::new(Fake::default());
        let (live, dead) = (jname(10), jname(11));
        *f.listed.lock().unwrap() = vec![
            old_pod(&live, "egret-a", 900, ROLE_JOB),
            old_pod(&dead, "egret-a", 900, ROLE_JOB),
        ];
        let e = exec(&f);
        // what JobRunner::reap does: stop what is listed and not owned by a queued/running run
        let owned = vec![live.clone()];
        for p in egret_dbt::orphan_pods(e.pods().await, &owned) {
            e.stop(&p).await;
        }
        assert_eq!(f.deleted(), vec![dead], "only the dead run's pod");
        assert!(!f.deleted().contains(&live));
    }

    #[tokio::test]
    async fn only_job_pods_in_which_nothing_runs_count_as_ended() {
        let f = Arc::new(Fake::default());
        let with_phase = |name: &str, instance: &str, phase: &str| {
            let mut p = old_pod(name, instance, 900, ROLE_JOB);
            p.status = Some(k8s_openapi::api::core::v1::PodStatus {
                phase: Some(phase.to_string()),
                ..Default::default()
            });
            p
        };
        *f.listed.lock().unwrap() = vec![
            with_phase(&jname(1), "egret-a", "Running"),
            with_phase(&jname(2), "egret-a", "Failed"),
            with_phase(&jname(3), "egret-a", "Succeeded"),
            with_phase(&jname(5), "egret-b", "Failed"), // another install's
            old_pod(&jname(6), "egret-a", 900, ROLE_JOB), // no status
        ];
        assert_eq!(exec(&f).ended_pods().await, vec![jname(2), jname(3)]);
    }

    #[tokio::test]
    async fn a_pod_still_pending_after_its_start_deadline_counts_as_ended() {
        let f = Arc::new(Fake::default());
        let pending = |name: &str, instance: &str, age_s: i64| {
            let mut p = old_pod(name, instance, age_s, ROLE_JOB);
            p.status = Some(k8s_openapi::api::core::v1::PodStatus {
                phase: Some("Pending".to_string()),
                ..Default::default()
            });
            p
        };
        let mut e = exec(&f);
        e.cfg.start_timeout = Duration::from_secs(300);
        *f.listed.lock().unwrap() = vec![
            // Its driver, if alive, is still waiting for it (or has just given up).
            pending(&jname(1), "egret-a", 30),
            pending(&jname(2), "egret-a", 330),
            // Past the deadline and the margin: nobody waits for it any more.
            pending(&jname(3), "egret-a", 400),
            pending(&jname(4), "egret-b", 900),
        ];
        assert_eq!(e.ended_pods().await, vec![jname(3)]);
    }

    #[tokio::test]
    async fn stop_and_cancel_only_ever_delete_job_pods() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        for bad in [
            "dbt-s-0123",
            "dbt-wc-abc",
            "kube-dns",
            "",
            "dbt-j-../x",
            "dbt-j-ABC",
        ] {
            e.stop(bad).await;
            e.cancel(bad).await;
        }
        assert!(f.deleted().is_empty(), "{:?}", f.deleted());
        e.stop(&jname(5)).await;
        assert_eq!(f.deleted(), vec![jname(5)]);
    }

    #[test]
    fn the_session_launcher_never_matches_a_job_pod() {
        let r = run();
        let pod = build_job_pod(&r, &cfg()).unwrap();
        assert!(
            !crate::dbt_pod_k8s::is_egret_dbt(&pod.metadata),
            "no volume label"
        );
        assert!(!crate::dbt_pod_k8s::is_our_pod_ref(&job_pod_name(r.id)));
        let l = pod.metadata.labels.unwrap();
        assert_eq!(
            l["app"], APP_LABEL,
            "the chart's network policy still applies"
        );
        assert!(!l.contains_key("egret.io/volume"));
        assert!(is_job_ref(&job_pod_name(r.id)));
    }

    // ---- 5: the deferral state is staged outside the checkout ---------------------------------

    #[tokio::test]
    async fn the_deferral_state_is_staged_by_the_pod_outside_the_checkout() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let dir = e.put_state(&pod, b"{\"nodes\":{}}").await.unwrap();
        assert_eq!(dir, STATE_DIR);
        assert!(
            !dir.starts_with(&format!("{WORK_DIR}/repo")),
            "beside the checkout, not in it"
        );
        let c = &f.execs_of("put-state")[0];
        assert_eq!(c.2, b"{\"nodes\":{}}");
        assert!(
            !c.1.join(" ").contains("nodes"),
            "the manifest is stdin, not argv"
        );
        // an answer that is not the staged directory is refused (the runner would pass it to dbt)
        f.reply("put-state", 0, b"/work/repo/state\n");
        assert!(e.put_state(&pod, b"{}").await.is_err());
        f.reply("put-state", 1, b"/work/state\n");
        assert!(e.put_state(&pod, b"{}").await.is_err());
        assert!(
            e.put_state("dbt-s-1", b"{}").await.is_err(),
            "not a job pod"
        );
    }

    // ---- 7: a timeout kills the pod ------------------------------------------------------------

    #[tokio::test]
    async fn a_timeout_deletes_the_pod() {
        // the pod's own watchdog fired (exit 124)
        let f = Arc::new(Fake::default());
        f.reply("step", 124, b"");
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(&pod, 0, "build", &engine(), Duration::from_secs(30), tx)
            .await;
        assert_eq!(end, StepEnd::TimedOut);
        assert_eq!(f.deleted(), vec![pod]);
        // a pod that stopped answering: egret cuts it after timeout + grace
        let f = Arc::new(Fake::default());
        f.hang_step.store(true, Ordering::SeqCst);
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(&pod, 0, "build", &engine(), Duration::from_millis(20), tx)
            .await;
        assert_eq!(end, StepEnd::TimedOut);
        assert_eq!(f.execs_of("interrupt").len(), 1, "before the pod goes");
        assert_eq!(f.deleted(), vec![pod]);
    }

    /// Waits for `done` for at most a second.
    async fn eventually(done: impl Fn() -> bool) -> bool {
        for _ in 0..200 {
            if done() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        false
    }

    async fn hanging_step(
        f: &Arc<Fake>,
        e: &Arc<KubernetesJobExecutor>,
        pod: &str,
    ) -> tokio::task::JoinHandle<StepEnd> {
        f.hang_step.store(true, Ordering::SeqCst);
        let (e, pod) = (e.clone(), pod.to_string());
        let step = tokio::spawn(async move {
            let (tx, _rx) = mpsc::unbounded_channel();
            e.run_step(&pod, 0, "build", &engine(), Duration::from_secs(60), tx)
                .await
        });
        assert!(eventually(|| f.execs_of("step").len() == 1).await);
        step
    }

    /// A pod delete is a SIGKILL (grace 0): dbt is interrupted first, so that it cancels its
    /// warehouse queries, and the caller of `cancel` does not wait for it.
    #[tokio::test]
    async fn a_cancel_answers_at_once_and_interrupts_dbt_before_the_pod_is_deleted() {
        let f = Arc::new(Fake::default());
        f.hold_interrupt.store(true, Ordering::SeqCst);
        let e = Arc::new(exec(&f));
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let step = hanging_step(&f, &e, &pod).await;
        tokio::time::timeout(Duration::from_millis(200), e.cancel(&pod))
            .await
            .expect("cancel answers at once");
        assert!(eventually(|| f.execs_of("interrupt").len() == 1).await);
        // The runner stops the pod of a cancelled run: it waits for the interrupt too.
        let (e2, p2) = (e.clone(), pod.clone());
        let stop = tokio::spawn(async move { e2.stop(&p2).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(f.deleted().is_empty(), "{:?}", f.deleted());
        assert!(!stop.is_finished());
        f.hold_interrupt.store(false, Ordering::SeqCst);
        stop.await.unwrap();
        assert!(f.deleted().iter().all(|d| *d == pod) && !f.deleted().is_empty());
        step.await.unwrap();
        assert_eq!(f.execs_of("interrupt").len(), 1, "once");
    }

    /// The replica that gets the cancel need not be the one that runs the step.
    #[tokio::test]
    async fn a_cancel_of_a_step_this_replica_does_not_run_interrupts_it_too() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        e.cancel(&pod).await;
        assert!(eventually(|| f.deleted() == vec![pod.clone()]).await);
        assert_eq!(f.execs_of("interrupt").len(), 1);
    }

    #[tokio::test]
    async fn a_stop_interrupts_a_dropped_step_but_not_an_ended_one() {
        let f = Arc::new(Fake::default());
        let e = Arc::new(exec(&f));
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(&pod, 0, "build", &engine(), Duration::from_secs(30), tx)
            .await;
        assert_eq!(end, StepEnd::Success);
        e.stop(&pod).await;
        assert!(f.execs_of("interrupt").is_empty());

        let f = Arc::new(Fake::default());
        let e = Arc::new(exec(&f));
        let step = hanging_step(&f, &e, &pod).await;
        step.abort();
        let _ = step.await;
        e.stop(&pod).await;
        assert_eq!(f.execs_of("interrupt").len(), 1);
        assert_eq!(f.deleted(), vec![pod]);
    }

    /// At a server shutdown the running dbt is interrupted; the run is left to the reaper.
    #[tokio::test]
    async fn a_shutdown_interrupts_the_running_steps_and_reports_no_end() {
        let f = Arc::new(Fake::default());
        f.int_ends_step.store(true, Ordering::SeqCst);
        let e = Arc::new(exec(&f));
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let step = hanging_step(&f, &e, &pod).await;
        e.shutdown().await;
        assert_eq!(f.execs_of("interrupt").len(), 1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!step.is_finished(), "no step end after the shutdown");
        assert!(f.deleted().is_empty(), "{:?}", f.deleted());
        // and no new step starts
        let (tx, _rx) = mpsc::unbounded_channel();
        let engine = engine();
        let next = e.run_step(&pod, 1, "test", &engine, Duration::from_secs(30), tx);
        assert!(tokio::time::timeout(Duration::from_millis(100), next)
            .await
            .is_err());
        assert_eq!(f.execs_of("step").len(), 1);
        step.abort();
    }

    #[tokio::test]
    async fn a_failed_step_keeps_its_pod_and_a_cancel_deletes_it() {
        let f = Arc::new(Fake::default());
        f.reply("step", 1, b"");
        let e = exec(&f);
        let pod = job_pod_name(uuid::Uuid::new_v4());
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(&pod, 0, "build", &engine(), Duration::from_secs(30), tx)
            .await;
        assert!(matches!(end, StepEnd::Failed(_)));
        assert!(
            f.deleted().is_empty(),
            "the runner stops it when the run ends"
        );
        // a cancel while a step runs
        let f = Arc::new(Fake::default());
        f.hang_step.store(true, Ordering::SeqCst);
        let e = Arc::new(exec(&f));
        let (tx, _rx) = mpsc::unbounded_channel();
        let (e2, p2) = (e.clone(), pod.clone());
        let step = tokio::spawn(async move {
            e2.run_step(&p2, 0, "build", &engine(), Duration::from_secs(60), tx)
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        e.cancel(&pod).await;
        assert_eq!(step.await.unwrap(), StepEnd::Cancelled);
        assert_eq!(f.deleted(), vec![pod]);
    }

    // ---- the guards of the job pod: the dbt uid never holds a secret --------------------------

    /// Every place a secret could travel, for one start and one step.
    async fn one_run(f: &Arc<Fake>) {
        let e = exec(f);
        let s = e.start(&run(), "main").await.unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        assert_eq!(
            e.run_step(
                &s.pod_ref,
                0,
                "build",
                &engine(),
                Duration::from_secs(30),
                tx
            )
            .await,
            StepEnd::Success
        );
    }

    #[tokio::test]
    async fn the_dbt_container_is_never_handed_the_engine_token_or_the_git_credential() {
        let f = Arc::new(Fake::default());
        one_run(&f).await;
        // every exec that runs in the dbt container: none carries either secret
        for (_, argv, stdin) in f.execs.lock().unwrap().iter() {
            let text = String::from_utf8_lossy(stdin).to_string() + &argv.join(" ");
            if mode_of(argv).starts_with("ctl:") {
                continue; // the gate's own execs
            }
            assert!(
                !text.contains(&fake_token()),
                "token in a dbt exec: {argv:?}"
            );
            assert!(
                !text.contains(&grant_secret()),
                "credential in a dbt exec: {argv:?}"
            );
        }
        // the gate is the only one that gets them, and only on stdin
        let grant = String::from_utf8_lossy(&f.execs_of("ctl:grant")[0].2).to_string();
        assert!(grant.contains(&grant_secret()));
        let spec_json = serde_json::to_string(&f.created.lock().unwrap().clone()).unwrap();
        for secret in [fake_token(), grant_secret()] {
            assert!(!spec_json.contains(&secret), "secret in the pod spec");
        }
        for (_, argv, _) in f.execs.lock().unwrap().iter() {
            assert!(!argv.join(" ").contains(&grant_secret()));
        }
    }

    #[test]
    fn the_gate_has_its_own_uid_and_mounts_and_no_secret_at_start() {
        let pod = build_job_pod(&run(), &cfg()).unwrap();
        let cs = pod.spec.unwrap().containers;
        let names: Vec<&str> = cs.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["dbt", "gate"]);
        let (dbt, gate) = (&cs[0], &cs[1]);
        let uid = |c: &Container| c.security_context.as_ref().unwrap().run_as_user;
        assert_eq!(uid(gate), Some(GITD_UID));
        assert_ne!(uid(dbt), uid(gate), "dbt and the gate must not share a uid");
        let mounts = |c: &Container| -> Vec<(String, bool)> {
            c.volume_mounts
                .iter()
                .flatten()
                .map(|m| (m.name.clone(), m.read_only.unwrap_or(false)))
                .collect()
        };
        let (dm, gm) = (mounts(dbt), mounts(gate));
        // the gate's private volumes are not dbt's, and dbt's work volume is not the gate's
        for private in ["gate-ctl", "gate-tmp"] {
            assert!(gm.iter().any(|m| m.0 == private));
            assert!(!dm.iter().any(|m| m.0 == private), "dbt mounts {private}");
        }
        for dbt_only in ["work", "home", "tmp"] {
            assert!(
                !gm.iter().any(|m| m.0 == dbt_only),
                "gate mounts {dbt_only}"
            );
        }
        // the mirror: gate writes, dbt only reads
        assert!(gm.contains(&("gate-mirror".into(), false)));
        assert!(dm.contains(&("gate-mirror".into(), true)));
        // nothing secret at start: no Secret reference, no credential-looking env
        assert!(gate.env.iter().flatten().all(|e| e.value_from.is_none()));
        assert!(gate.ports.is_none() && dbt.ports.is_none());
        assert!(gate.readiness_probe.as_ref().unwrap().exec.is_some());
    }

    #[tokio::test]
    async fn the_engine_token_is_cleared_from_the_gate_when_the_step_ends() {
        let f = Arc::new(Fake::default());
        one_run(&f).await;
        let order: Vec<String> = f
            .execs
            .lock()
            .unwrap()
            .iter()
            .map(|e| mode_of(&e.1))
            .collect();
        let at = |m: &str| order.iter().position(|x| x == m).unwrap();
        assert!(at("ctl:engine") < at("step") && at("step") < at("ctl:clear"));
    }

    #[tokio::test]
    async fn a_step_does_not_run_when_the_gate_cannot_take_the_engine() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let s = e.start(&run(), "main").await.unwrap();
        f.reply("ctl:engine", 4, b"{\"code\":\"refused\"}");
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(
                &s.pod_ref,
                0,
                "build",
                &engine(),
                Duration::from_secs(30),
                tx,
            )
            .await;
        assert!(matches!(end, StepEnd::Failed(_)));
        assert!(
            f.execs_of("step").is_empty(),
            "dbt must not run without the proxy"
        );
    }

    #[tokio::test]
    async fn an_engine_without_a_token_is_refused_before_anything_runs() {
        let f = Arc::new(Fake::default());
        let e = exec(&f);
        let s = e.start(&run(), "main").await.unwrap();
        let mut eng = engine();
        eng.as_object_mut().unwrap().remove("token");
        let (tx, _rx) = mpsc::unbounded_channel();
        let end = e
            .run_step(&s.pod_ref, 0, "build", &eng, Duration::from_secs(30), tx)
            .await;
        assert!(matches!(end, StepEnd::Failed(_)));
        assert!(f.execs_of("step").is_empty() && f.execs_of("ctl:engine").is_empty());
    }

    #[tokio::test]
    async fn a_run_whose_repository_is_refused_never_starts_and_says_nothing_secret() {
        let f = Arc::new(Fake::default());
        *f.grant_error.lock().unwrap() = Some("the repository host is not allowed".into());
        let r = run();
        let err = exec(&f).start(&r, "main").await.unwrap_err();
        assert_eq!(err, "the repository host is not allowed");
        assert!(f.execs_of("checkout").is_empty() && f.execs_of("ctl:grant").is_empty());
        assert_eq!(
            f.deleted(),
            vec![job_pod_name(r.id)],
            "the pod goes with the run"
        );
    }

    #[tokio::test]
    async fn a_pod_whose_gate_is_not_ready_is_not_started_on() {
        let f = Arc::new(Fake::default());
        *f.phase.lock().unwrap() = Some("Running".into());
        f.created.lock().unwrap().clear();
        // a pod that is Running but whose Ready condition is False (the gate's probe failing)
        struct NotReady(Arc<Fake>);
        #[async_trait]
        impl Cluster for NotReady {
            async fn create_pod(&self, p: &Pod) -> Result<(), String> {
                self.0.create_pod(p).await
            }
            async fn get_pod(&self, n: &str) -> Result<Option<Pod>, String> {
                let mut p = self.0.get_pod(n).await?;
                if let Some(pod) = p.as_mut() {
                    for c in pod.status.as_mut().unwrap().conditions.as_mut().unwrap() {
                        c.status = "False".into();
                    }
                }
                Ok(p)
            }
            async fn list_pods(&self, s: &str) -> Result<Vec<Pod>, String> {
                self.0.list_pods(s).await
            }
            async fn delete_pod(&self, n: &str) -> Result<(), String> {
                self.0.delete_pod(n).await
            }
            async fn exec(
                &self,
                pod: &str,
                container: &str,
                argv: Vec<String>,
                stdin: Vec<u8>,
                out: mpsc::UnboundedSender<Vec<u8>>,
            ) -> Result<i32, String> {
                self.0.exec(pod, container, argv, stdin, out).await
            }
        }
        let mut e = KubernetesJobExecutor::new(Arc::new(NotReady(f.clone())), f.clone(), cfg())
            .with_timing(Duration::from_millis(5), Duration::from_millis(50));
        e.cfg.start_timeout = Duration::from_millis(40);
        assert!(e.start(&run(), "main").await.is_err());
        assert!(
            f.execs.lock().unwrap().is_empty(),
            "no secret goes to a gate that is not ready"
        );
    }

    // ---- QA PoC (review of #1038): a run still in start() has no pod_ref yet -----------------

    /// Delegates to `Fake`, but the checkout exec waits until released, and the pod the executor
    /// created is listed with a creation time of two minutes ago (a slow image pull plus a big
    /// clone: the start window is `start_timeout` 60 s plus a checkout that may take 600 s).
    struct SlowCheckout {
        inner: Arc<Fake>,
        in_checkout: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Cluster for SlowCheckout {
        async fn create_pod(&self, pod: &Pod) -> Result<(), String> {
            self.inner.create_pod(pod).await?;
            let mut aged = pod.clone();
            aged.metadata.creation_timestamp =
                Some(Time(Utc::now() - chrono::Duration::seconds(120)));
            self.inner.listed.lock().unwrap().push(aged);
            Ok(())
        }
        async fn get_pod(&self, name: &str) -> Result<Option<Pod>, String> {
            self.inner.get_pod(name).await
        }
        async fn list_pods(&self, selector: &str) -> Result<Vec<Pod>, String> {
            self.inner.list_pods(selector).await
        }
        async fn delete_pod(&self, name: &str) -> Result<(), String> {
            self.inner.delete_pod(name).await
        }
        async fn exec(
            &self,
            pod: &str,
            container: &str,
            argv: Vec<String>,
            stdin: Vec<u8>,
            out: mpsc::UnboundedSender<Vec<u8>>,
        ) -> Result<i32, String> {
            if mode_of(&argv) == "checkout" {
                self.in_checkout.notify_one();
                self.release.notified().await;
            }
            self.inner.exec(pod, container, argv, stdin, out).await
        }
    }

    #[tokio::test]
    async fn poc_the_reaper_never_lists_the_pod_of_a_run_that_is_still_starting() {
        let f = Arc::new(Fake::default());
        let (in_checkout, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let cluster = Arc::new(SlowCheckout {
            inner: f.clone(),
            in_checkout: in_checkout.clone(),
            release: release.clone(),
        });
        let e = Arc::new(
            KubernetesJobExecutor::new(cluster, f.clone(), cfg())
                .with_timing(Duration::from_millis(5), Duration::from_millis(50)),
        );
        let r = run();
        let name = job_pod_name(r.id);
        let (e2, r2) = (e.clone(), r.clone());
        let start = tokio::spawn(async move { e2.start(&r2, "main").await });
        in_checkout.notified().await; // start() is mid-checkout: no pod_ref is saved yet
                                      // `JobRunner::reap` stops every pod of `pods()` that `owned_pods()` (pod_ref IS NOT NULL)
                                      // does not name. This run's pod_ref is NULL until start() returns.
        let listed = e.pods().await;
        release.notify_one();
        let started = start.await.unwrap().unwrap();
        assert_eq!(started.pod_ref, name);
        assert!(
            !listed.contains(&name),
            "the reaper would delete the pod of a run that is still being started (listed: {listed:?})"
        );
    }

    // ---- F1 / F3: the reaper never sees a starting pod; the job pod's own namespace and SA ---

    #[test]
    fn a_starting_mark_is_dropped_when_start_ends_however_it_ends() {
        let set: Arc<Mutex<HashSet<String>>> = Default::default();
        {
            let _g = Starting::new(&set, "dbt-j-a");
            assert!(set.lock().unwrap().contains("dbt-j-a"));
        }
        assert!(
            set.lock().unwrap().is_empty(),
            "a pod stays hidden from the reaper for ever"
        );
    }

    #[tokio::test]
    async fn a_failed_start_deletes_the_pod_and_clears_its_mark() {
        let f = Arc::new(Fake::default());
        *f.grant_error.lock().unwrap() = Some("denied".into());
        let e = exec(&f);
        assert!(e.start(&run(), "main").await.is_err());
        assert!(e.starting.lock().unwrap().is_empty());
    }

    #[test]
    fn both_containers_use_the_image_for_the_runs_dbt_version() {
        let mut c = cfg();
        c.image_1_11 = Some("img:11".into());
        c.image_1_12 = Some("img:12".into());
        for (version, want) in [
            ("1.10", "ghcr.io/egret-data/egret-dbt:1"),
            ("1.11", "img:11"),
            ("1.12", "img:12"),
        ] {
            let mut r = run();
            r.dbt_version = version.into();
            let cs = build_job_pod(&r, &c).unwrap().spec.unwrap().containers;
            for ct in &cs {
                assert_eq!(ct.image.as_deref(), Some(want), "{version}: {}", ct.name);
            }
            assert_eq!(cs.len(), 2, "dbt and gate");
        }
        // A minor whose image is not configured is refused, naming version and config key.
        let c = cfg();
        let mut r = run();
        r.dbt_version = "1.12".into();
        let err = build_job_pod(&r, &c).unwrap_err();
        assert!(
            err.contains("dbt_version_unavailable")
                && err.contains("1.12")
                && err.contains("dbt.pod.image_1_12"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_run_whose_dbt_version_has_no_image_creates_no_pod() {
        let f = Arc::new(Fake::default());
        let e = KubernetesJobExecutor::new(f.clone(), f.clone(), cfg())
            .with_timing(Duration::from_millis(5), Duration::from_millis(50));
        let mut r = run();
        r.dbt_version = "1.12".into();
        let err = e.start(&r, "main").await.unwrap_err();
        assert!(
            err.contains("dbt_version_unavailable")
                && err.contains("1.12")
                && err.contains("dbt.pod.image_1_12"),
            "{err}"
        );
        assert!(
            f.created.lock().unwrap().is_empty(),
            "the fake cluster saw no create call"
        );
        assert!(f.deleted().is_empty(), "nothing to delete");
        assert!(f.execs.lock().unwrap().is_empty(), "no exec");
        assert!(e.starting.lock().unwrap().is_empty(), "no starting mark");
    }

    #[test]
    fn the_job_pod_runs_as_the_pinned_service_account_with_no_token() {
        let pod = build_job_pod(&run(), &cfg()).unwrap();
        let spec = pod.spec.unwrap();
        assert_eq!(spec.service_account_name.as_deref(), Some("egret-dbt-job"));
        assert_eq!(spec.automount_service_account_token, Some(false));
    }
}
