//! `dbt.launcher = "kubernetes"`: one hardened Pod per dbt Studio session, plus a PVC per
//! (workspace, project, user) for the working copy. Implements `egret_dbt::DbtSessionLauncher`.
//!
//! Copied from and adapted to `apps_pod_k8s` (spec §11.7): nothing is shared on purpose until a
//! second user of the helpers exists. What differs from the app pods:
//!
//! * **The session bearer is never in the Pod spec.** egret creates a per-session `Secret`; the
//!   container reads `EGRET_DBT_TOKEN` through `secretKeyRef`, so `kubectl get pod -o yaml` and
//!   the API audit log do not show it. The Secret is owned by the Pod (its deletion follows the
//!   Pod's). The token is not in annotations, labels, errors or logs either.
//! * **The working copy is a PVC, not owned by the Pod.** It is created on first use and kept
//!   when the Pod is stopped, reaped or fails: the user's uncommitted edits survive. egret deletes
//!   it only when the PROJECT is deleted (`delete_project_volumes`, then the orphan reaper's
//!   retry), and only claims it can prove it made (see `pvc_owner`); the PVC is named from a
//!   hash of the volume key, so it is DNS-safe and stable.
//! * **A fixed port** (8080, the image's `EGRET_DBT_PORT`) and an HTTP readiness probe on the
//!   unauthenticated `/healthz`.
//! * **Idle** is not tracked here: `SessionManager::reap_idle` reads `last_used` from the
//!   database and calls `stop`. This launcher survives an egret restart (the pod and Secret are in
//!   the cluster): startup reconcile ADOPTS a `ready` session's pod (`adopt`: Running and Ready,
//!   bearer read back from its Secret, endpoint from the pod IP) and fails it only when the pod is
//!   gone or unusable.
//! * The root filesystem is read-only; `/workspace` (PVC), `/home/egret` and `/tmp` are writable;
//!   an optional ConfigMap provides `/etc/egret-dbt/known_hosts` for ssh git remotes.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use egret_dbt::pki::{host_for, CaSet, Pki, LEAF_TTL, MAX_SESSION_AGE};
use egret_dbt::{Adopted, DbtSessionLauncher, LaunchSpec, Launched, VolumeCleanup};
use k8s_openapi::api::core::v1::{
    Capabilities, ConfigMapVolumeSource, Container, ContainerPort, EmptyDirVolumeSource, EnvVar,
    EnvVarSource, HTTPGetAction, KeyToPath, LocalObjectReference, PersistentVolumeClaim,
    PersistentVolumeClaimSpec, PersistentVolumeClaimVolumeSource, Pod, PodSecurityContext, PodSpec,
    Probe, ResourceRequirements, SeccompProfile, Secret, SecretKeySelector, SecretVolumeSource,
    SecurityContext, TCPSocketAction, Volume, VolumeMount, VolumeResourceRequirements,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{ObjectMeta, OwnerReference};
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use kube::api::{Api, DeleteParams, ListParams, Patch, PatchParams, PostParams};
use sha2::{Digest, Sha256};

/// The image's `EGRET_DBT_PORT`.
pub const DBT_PORT: i32 = 8080;
/// The git sidecar's port (`EGRET_GITD_PORT`, #1002).
pub const GITD_PORT: i32 = 8081;
/// The sidecar's uid: not the dbt uid (1000), so dbt cannot read its environment or files. The
/// group is the shared 1000, so the working copy stays group-writable for both.
pub const GITD_UID: i64 = 2000;
const GITD_RUN_DIR: &str = "/run/egret-gitd";
/// The sidecar's bare mirrors: read-write for gitd, read-only for dbt, which clones and fetches
/// from here itself (#1009). The sidecar never runs git on the dbt-writable workspace.
const GITD_MIRROR_DIR: &str = "/run/egret-mirror";
pub const APP_LABEL: &str = "egret-dbt";
const LABEL_VOLUME: &str = "egret.io/volume";
const ANN_VOLUME_KEY: &str = "egret.io/volume-key";
/// The project (simple UUID) a working-copy claim belongs to; set on claims created since
/// project delete started removing them. Older claims are matched by `pvc_owner` instead.
const LABEL_PROJECT: &str = "egret.io/dbt-project";
/// The install (`dbt.instance_id`, see `instance_label`) that created a claim. The orphan reaper
/// removes only claims whose label equals its own; claims without it are never reaped.
const LABEL_INSTANCE: &str = "egret.io/dbt-instance";
const ANN_SESSION: &str = "egret.io/session";
const POD_PREFIX: &str = "dbt-s-";
const KNOWN_HOSTS_DIR: &str = "/etc/egret-dbt";
const WORKSPACE_DIR: &str = "/workspace";
/// Where the session Secret's `tls.crt`, `tls.key` and `ca.crt` are mounted (#961).
const TLS_DIR: &str = "/etc/egret-tls";
/// The CA (`dbt.internal_ca.id`) that signed a pod's certificate, on its Secret.
const ANN_CA: &str = "egret.io/dbt-ca";

#[derive(Clone, Debug)]
pub struct K8sDbtConfig {
    pub namespace: String,
    pub image: String,
    pub image_pull_policy: String,
    pub pull_secret: Option<String>,
    pub cpu_request: String,
    pub mem_request: String,
    pub cpu_limit: String,
    pub mem_limit: String,
    pub storage_class: Option<String>,
    pub pvc_size: String,
    pub known_hosts_configmap: Option<String>,
    /// This install's id (`dbt.instance_id`), stamped on every claim it creates; the orphan
    /// reaper only removes claims that carry it.
    pub instance_id: String,
    /// How long `launch` waits for the pod to become ready (`dbt.start_timeout_secs`).
    pub start_timeout: Duration,
    /// The service account the pod runs as. `None` for a session pod (the namespace default);
    /// a job pod pins the chart's empty one (`dbt.job_service_account`).
    pub service_account: Option<String>,
    /// mTLS to the session pods (`dbt.k8s.tls`, #961). Session pods only: the job pods open no port.
    pub tls: bool,
}

impl K8sDbtConfig {
    /// The pod settings of `[dbt]` (`dbt.pod.*`, `dbt.instance_id`): shared by the session
    /// launcher and the job executor.
    pub fn from_dbt(dbt: &egret_config::DbtConfig) -> Self {
        let pod = &dbt.pod;
        Self {
            namespace: pod.namespace.clone(),
            image: pod.image.clone(),
            image_pull_policy: pod.image_pull_policy.clone(),
            pull_secret: pod.pull_secret.clone(),
            cpu_request: pod.cpu_request.clone(),
            mem_request: pod.mem_request.clone(),
            cpu_limit: pod.cpu_limit.clone(),
            mem_limit: pod.mem_limit.clone(),
            storage_class: pod.storage_class.clone(),
            pvc_size: pod.pvc_size.clone(),
            known_hosts_configmap: pod.known_hosts_configmap.clone(),
            instance_id: dbt.instance_id.clone(),
            start_timeout: Duration::from_secs(dbt.start_timeout_secs),
            service_account: None,
            tls: dbt.k8s.tls,
        }
    }

    /// The job executor's view: the same image, pull secret and sizes, but its own namespace
    /// (`dbt.job_namespace`, never the session pods') and the pinned service account.
    pub fn for_jobs(dbt: &egret_config::DbtConfig) -> Self {
        Self {
            namespace: dbt.job_namespace.clone(),
            service_account: Some(dbt.job_service_account.clone()),
            ..Self::from_dbt(dbt)
        }
    }
}

/// `dbt-s-<session id>`: DNS-safe (hex and dashes only). Pod and Secret share it.
pub fn pod_name(spec: &LaunchSpec) -> String {
    format!("{POD_PREFIX}{}", spec.session_id.simple())
}

/// `dbt-wc-<40 hex of sha256(volume key)>`: stable per (workspace, project, user), DNS-safe, and
/// short enough for a label value (the raw key is 98 characters).
pub fn pvc_name(volume_key: &str) -> String {
    format!("dbt-wc-{}", volume_hash(volume_key))
}

/// `dbt.instance_id` as a Kubernetes label value: used as is when it already is one (at most 63
/// characters, alphanumeric at both ends), otherwise `h-` and 24 hex of its sha256.
pub fn instance_label(id: &str) -> String {
    let valid = !id.is_empty()
        && id.len() <= 63
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.ends_with(|c: char| c.is_ascii_alphanumeric());
    if valid {
        id.to_string()
    } else {
        format!("h-{}", &hex::encode(Sha256::digest(id.as_bytes()))[..24])
    }
}

fn volume_hash(volume_key: &str) -> String {
    hex::encode(Sha256::digest(volume_key.as_bytes()))[..40].to_string()
}

fn labels(spec: &LaunchSpec) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("app".to_string(), APP_LABEL.to_string()),
        ("managed-by".to_string(), "egret".to_string()),
        (LABEL_VOLUME.to_string(), volume_hash(&spec.volume_key)),
    ])
}

/// The Secret holding the session bearer. `stringData`: the API server encodes it.
/// A session pod's certificate, its key and the CA to verify egret's client certificate with.
pub struct TlsFiles {
    pub ca_id: uuid::Uuid,
    pub cert_pem: String,
    pub key_pem: String,
    pub ca_pem: String,
}

pub fn build_secret(spec: &LaunchSpec, cfg: &K8sDbtConfig, tls: Option<&TlsFiles>) -> Secret {
    let mut data = BTreeMap::from([
        // Two keys, each referenced by one container only: dbt's container never gets the
        // sidecar's token (the one that registers git credentials).
        ("EGRET_DBT_TOKEN".to_string(), spec.bearer.clone()),
        ("EGRET_GIT_TOKEN".to_string(), spec.git_bearer.clone()),
    ]);
    let mut annotations = None;
    if let Some(t) = tls {
        data.insert("tls.crt".to_string(), t.cert_pem.clone());
        data.insert("tls.key".to_string(), t.key_pem.clone());
        data.insert("ca.crt".to_string(), t.ca_pem.clone());
        annotations = Some(BTreeMap::from([(ANN_CA.to_string(), t.ca_id.to_string())]));
    }
    Secret {
        metadata: ObjectMeta {
            name: Some(pod_name(spec)),
            namespace: Some(cfg.namespace.clone()),
            labels: Some(labels(spec)),
            annotations,
            ..Default::default()
        },
        type_: Some("Opaque".to_string()),
        string_data: Some(data),
        ..Default::default()
    }
}

/// The working-copy claim. Not owned by the Pod; kept across sessions.
pub fn build_pvc(spec: &LaunchSpec, cfg: &K8sDbtConfig) -> PersistentVolumeClaim {
    PersistentVolumeClaim {
        metadata: ObjectMeta {
            name: Some(pvc_name(&spec.volume_key)),
            namespace: Some(cfg.namespace.clone()),
            labels: Some(
                BTreeMap::from([
                    ("app".to_string(), APP_LABEL.to_string()),
                    ("managed-by".to_string(), "egret".to_string()),
                    (LABEL_VOLUME.to_string(), volume_hash(&spec.volume_key)),
                    (LABEL_INSTANCE.to_string(), instance_label(&cfg.instance_id)),
                ])
                .into_iter()
                .chain(
                    egret_dbt::parse_volume_key(&spec.volume_key)
                        .map(|(_, p, _)| (LABEL_PROJECT.to_string(), p.simple().to_string())),
                )
                .collect(),
            ),
            annotations: Some(BTreeMap::from([(
                ANN_VOLUME_KEY.to_string(),
                spec.volume_key.clone(),
            )])),
            ..Default::default()
        },
        spec: Some(PersistentVolumeClaimSpec {
            access_modes: Some(vec!["ReadWriteOnce".to_string()]),
            storage_class_name: cfg.storage_class.clone(),
            resources: Some(VolumeResourceRequirements {
                requests: Some(BTreeMap::from([(
                    "storage".to_string(),
                    Quantity(cfg.pvc_size.clone()),
                )])),
                limits: None,
            }),
            ..Default::default()
        }),
        status: None,
    }
}

pub(crate) fn plain(name: &str, value: &str) -> EnvVar {
    EnvVar {
        name: name.to_string(),
        value: Some(value.to_string()),
        value_from: None,
    }
}

fn from_secret(name: &str, key: &str) -> EnvVar {
    EnvVar {
        name: key.to_string(),
        value: None,
        value_from: Some(EnvVarSource {
            secret_key_ref: Some(SecretKeySelector {
                name: name.to_string(),
                key: key.to_string(),
                optional: Some(false),
            }),
            ..Default::default()
        }),
    }
}

pub(crate) fn empty_dir(name: &str, limit: &str) -> Volume {
    Volume {
        name: name.to_string(),
        empty_dir: Some(EmptyDirVolumeSource {
            medium: None,
            size_limit: Some(Quantity(limit.to_string())),
        }),
        ..Default::default()
    }
}

pub(crate) fn mount(name: &str, path: &str, read_only: bool) -> VolumeMount {
    VolumeMount {
        name: name.to_string(),
        mount_path: path.to_string(),
        read_only: read_only.then_some(true),
        ..Default::default()
    }
}

/// The pod-level security every egret dbt pod (session and job) runs with: non-root 1000/1000,
/// the runtime's default seccomp profile.
pub(crate) fn pod_security() -> PodSecurityContext {
    PodSecurityContext {
        run_as_non_root: Some(true),
        run_as_user: Some(1000),
        run_as_group: Some(1000),
        fs_group: Some(1000),
        seccomp_profile: Some(SeccompProfile {
            type_: "RuntimeDefault".to_string(),
            localhost_profile: None,
        }),
        ..Default::default()
    }
}

/// The container-level hardening shared by every container: no privilege escalation, a read-only
/// root file system, every capability dropped. `user` pins a uid (the git sidecar's).
pub(crate) fn container_security(user: Option<i64>) -> SecurityContext {
    SecurityContext {
        run_as_user: user,
        run_as_group: user.map(|_| 1000),
        run_as_non_root: user.map(|_| true),
        allow_privilege_escalation: Some(false),
        read_only_root_filesystem: Some(true),
        capabilities: Some(Capabilities {
            add: None,
            drop: Some(vec!["ALL".to_string()]),
        }),
        ..Default::default()
    }
}

/// The kubelet's readiness check. With mTLS the listener refuses a client without a certificate,
/// which the kubelet cannot present, so it checks only that the port accepts connections; egret's
/// own first call (with the certificate) is the real check.
fn readiness(port: i32, tls: bool) -> Probe {
    let (http_get, tcp_socket) = if tls {
        (
            None,
            Some(TCPSocketAction {
                port: IntOrString::Int(port),
                host: None,
            }),
        )
    } else {
        (
            Some(HTTPGetAction {
                path: Some("/healthz".to_string()),
                port: IntOrString::Int(port),
                ..Default::default()
            }),
            None,
        )
    };
    Probe {
        http_get,
        tcp_socket,
        initial_delay_seconds: Some(1),
        period_seconds: Some(2),
        failure_threshold: Some(3),
        ..Default::default()
    }
}

/// The hardened Pod. Pure (unit-tested without a cluster).
pub fn build_pod(spec: &LaunchSpec, cfg: &K8sDbtConfig) -> Pod {
    let name = pod_name(spec);
    let mut volumes = vec![
        Volume {
            name: "workspace".to_string(),
            persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                claim_name: pvc_name(&spec.volume_key),
                read_only: None,
            }),
            ..Default::default()
        },
        empty_dir("home", "256Mi"),
        empty_dir("tmp", "1Gi"),
        // The sidecar's own scratch (its temporary ssh key files, and the copy of a bundle to
        // push, at most 1 GiB: `MAX_BUNDLE` in gitd.py): dbt's container never mounts it.
        empty_dir("gitd-tmp", "1280Mi"),
        // The unix socket the session server reaches the sidecar on.
        empty_dir("gitd-run", "1Mi"),
        // The mirrors the sidecar fetches into; dbt gets it read-only.
        empty_dir("gitd-mirror", "2Gi"),
    ];
    let mut mounts = vec![
        mount("workspace", WORKSPACE_DIR, false),
        mount("home", "/home/egret", false),
        mount("tmp", "/tmp", false),
        mount("gitd-run", GITD_RUN_DIR, false),
        mount("gitd-mirror", GITD_MIRROR_DIR, true),
    ];
    let mut git_mounts = vec![
        mount("workspace", WORKSPACE_DIR, false),
        mount("gitd-tmp", "/tmp", false),
        mount("gitd-run", GITD_RUN_DIR, false),
        mount("gitd-mirror", GITD_MIRROR_DIR, false),
    ];
    let mut tls_env = vec![];
    if cfg.tls {
        // Only the three TLS files, never the bearer keys of the same Secret. 0440 rather than
        // 0400: the two containers run as different uids (1000, 2000) and share the pod's
        // group (`fsGroup`), which is how both read the key; no one else is in that group.
        volumes.push(Volume {
            name: "tls".to_string(),
            secret: Some(SecretVolumeSource {
                secret_name: Some(name.clone()),
                items: Some(
                    ["tls.crt", "tls.key", "ca.crt"]
                        .map(|k| KeyToPath {
                            key: k.to_string(),
                            path: k.to_string(),
                            mode: None,
                        })
                        .to_vec(),
                ),
                default_mode: Some(0o440),
                optional: Some(false),
            }),
            ..Default::default()
        });
        tls_env.push(plain("EGRET_DBT_TLS_DIR", TLS_DIR));
        mounts.push(mount("tls", TLS_DIR, true));
    }
    if cfg.tls {
        git_mounts.push(mount("tls", TLS_DIR, true));
    }
    if let Some(cm) = &cfg.known_hosts_configmap {
        volumes.push(Volume {
            name: "known-hosts".to_string(),
            config_map: Some(ConfigMapVolumeSource {
                name: cm.clone(),
                items: Some(vec![KeyToPath {
                    key: "known_hosts".to_string(),
                    path: "known_hosts".to_string(),
                    mode: None,
                }]),
                default_mode: Some(0o444),
                optional: Some(false),
            }),
            ..Default::default()
        });
        // ssh host keys are checked by the git sidecar, the only process that runs ssh.
        git_mounts.push(mount("known-hosts", KNOWN_HOSTS_DIR, true));
    }
    let container = Container {
        name: "dbt".to_string(),
        image: Some(cfg.image.clone()),
        image_pull_policy: Some(cfg.image_pull_policy.clone()),
        // The image's ENTRYPOINT is `tini --` and its CMD `python -m egret_dbt_server`.
        ports: Some(vec![ContainerPort {
            container_port: DBT_PORT,
            protocol: Some("TCP".to_string()),
            ..Default::default()
        }]),
        env: Some(
            [
                plain("EGRET_DBT_PORT", &DBT_PORT.to_string()),
                plain("EGRET_DBT_HOST", "0.0.0.0"),
                plain("EGRET_DBT_WORKSPACE", WORKSPACE_DIR),
                plain("EGRET_GITD_SOCKET", &format!("{GITD_RUN_DIR}/gitd.sock")),
                plain("EGRET_GITD_MIRROR", GITD_MIRROR_DIR),
                from_secret(&name, "EGRET_DBT_TOKEN"),
            ]
            .into_iter()
            .chain(tls_env.clone())
            .collect(),
        ),
        resources: Some(ResourceRequirements {
            requests: Some(BTreeMap::from([
                ("cpu".to_string(), Quantity(cfg.cpu_request.clone())),
                ("memory".to_string(), Quantity(cfg.mem_request.clone())),
            ])),
            limits: Some(BTreeMap::from([
                ("cpu".to_string(), Quantity(cfg.cpu_limit.clone())),
                ("memory".to_string(), Quantity(cfg.mem_limit.clone())),
            ])),
            claims: None,
        }),
        readiness_probe: Some(readiness(DBT_PORT, cfg.tls)),
        security_context: Some(container_security(None)),
        volume_mounts: Some(mounts),
        ..Default::default()
    };
    // Git runs here (#1002): same image, its own uid, the only holder of the repository credential.
    let git = Container {
        name: "gitd".to_string(),
        image: Some(cfg.image.clone()),
        image_pull_policy: Some(cfg.image_pull_policy.clone()),
        // Keeps the image's tini ENTRYPOINT; replaces its CMD.
        args: Some(
            ["python", "-m", "egret_dbt_server.gitd"]
                .map(str::to_string)
                .to_vec(),
        ),
        ports: Some(vec![ContainerPort {
            container_port: GITD_PORT,
            protocol: Some("TCP".to_string()),
            ..Default::default()
        }]),
        env: Some(
            [
                plain("EGRET_GITD_PORT", &GITD_PORT.to_string()),
                plain("EGRET_GITD_HOST", "0.0.0.0"),
                plain("EGRET_GITD_SOCKET", &format!("{GITD_RUN_DIR}/gitd.sock")),
                plain("EGRET_DBT_WORKSPACE", WORKSPACE_DIR),
                plain("EGRET_GITD_MIRROR", GITD_MIRROR_DIR),
                from_secret(&name, "EGRET_GIT_TOKEN"),
            ]
            .into_iter()
            .chain(tls_env)
            .collect(),
        ),
        resources: Some(ResourceRequirements {
            requests: Some(BTreeMap::from([
                ("cpu".to_string(), Quantity("50m".to_string())),
                ("memory".to_string(), Quantity("64Mi".to_string())),
            ])),
            limits: Some(BTreeMap::from([
                ("cpu".to_string(), Quantity("500m".to_string())),
                ("memory".to_string(), Quantity("256Mi".to_string())),
            ])),
            claims: None,
        }),
        readiness_probe: Some(readiness(GITD_PORT, cfg.tls)),
        security_context: Some(container_security(Some(GITD_UID))),
        volume_mounts: Some(git_mounts),
        ..Default::default()
    };
    Pod {
        metadata: ObjectMeta {
            name: Some(name),
            namespace: Some(cfg.namespace.clone()),
            labels: Some(labels(spec)),
            annotations: Some(BTreeMap::from([(
                ANN_SESSION.to_string(),
                spec.session_id.to_string(),
            )])),
            ..Default::default()
        },
        spec: Some(PodSpec {
            // A dbt session is stateful; the kubelet must not restart it behind egret's back.
            restart_policy: Some("Never".to_string()),
            termination_grace_period_seconds: Some(10),
            automount_service_account_token: Some(false),
            enable_service_links: Some(false),
            image_pull_secrets: cfg
                .pull_secret
                .as_ref()
                .map(|n| vec![LocalObjectReference { name: n.clone() }]),
            security_context: Some(pod_security()),
            containers: vec![container, git],
            volumes: Some(volumes),
            ..Default::default()
        }),
        status: None,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PodState {
    Spawning,
    Ready(String),
    Failed(String),
}

fn pod_state(p: &Pod) -> PodState {
    if p.metadata.deletion_timestamp.is_some() {
        return PodState::Failed("the dbt pod is being deleted".into());
    }
    let Some(status) = &p.status else {
        return PodState::Spawning;
    };
    for cs in status.container_statuses.iter().flatten() {
        if let Some(t) = cs.state.as_ref().and_then(|s| s.terminated.as_ref()) {
            return PodState::Failed(format!(
                "the dbt session server exited with status {}",
                t.exit_code
            ));
        }
        if let Some(reason) = cs
            .state
            .as_ref()
            .and_then(|s| s.waiting.as_ref())
            .and_then(|w| w.reason.as_deref())
        {
            if matches!(
                reason,
                "ImagePullBackOff"
                    | "ErrImagePull"
                    | "CrashLoopBackOff"
                    | "CreateContainerConfigError"
                    | "CreateContainerError"
                    | "InvalidImageName"
            ) {
                return PodState::Failed(format!("the dbt pod cannot start ({reason})"));
            }
        }
    }
    // Ready needs both containers: the session server and its git sidecar.
    let ready = |name: &str| {
        status
            .container_statuses
            .iter()
            .flatten()
            .any(|cs| cs.name == name && cs.ready)
    };
    if ready("dbt") && ready("gitd") {
        if let Some(ip) = &status.pod_ip {
            return PodState::Ready(ip.clone());
        }
    }
    if status.phase.as_deref() == Some("Failed") {
        return PodState::Failed(
            status
                .reason
                .clone()
                .unwrap_or_else(|| "the dbt pod failed".into()),
        );
    }
    PodState::Spawning
}

pub(crate) fn api_err(what: &str, e: kube::Error) -> String {
    format!("{what}: {e}")
}

pub(crate) fn is_status(e: &kube::Error, code: u16) -> bool {
    matches!(e, kube::Error::Api(r) if r.code == code)
}

/// `stop` only ever touches names it could have generated.
/// The (workspace, project) a working-copy claim belongs to, only when egret can prove it made
/// it: egret's labels, the annotated volume key parses, the claim's name is the hash of that key
/// (so a renamed or hand-made claim is skipped), and a project label, when present, agrees.
/// Claims from before the project label existed are matched through the key alone.
fn pvc_owner(pvc: &PersistentVolumeClaim) -> Option<(uuid::Uuid, uuid::Uuid)> {
    if !is_egret_dbt(&pvc.metadata) {
        return None;
    }
    let key = pvc.metadata.annotations.as_ref()?.get(ANN_VOLUME_KEY)?;
    let (ws, project, _) = egret_dbt::parse_volume_key(key)?;
    if pvc.metadata.name.as_deref() != Some(pvc_name(key).as_str()) {
        return None;
    }
    if let Some(l) = pvc
        .metadata
        .labels
        .as_ref()
        .and_then(|l| l.get(LABEL_PROJECT))
    {
        if *l != project.simple().to_string() {
            return None;
        }
    }
    Some((ws, project))
}

/// A claim already being deleted (`deletionTimestamp` set, e.g. waiting on a finalizer).
fn is_terminating(pvc: &PersistentVolumeClaim) -> bool {
    pvc.metadata.deletion_timestamp.is_some()
}

/// Which claims a cleanup of `(workspace, project)` may delete. `only_instance` is the reaper's
/// restriction: just claims labelled with this install's id (an unlabelled or foreign claim is
/// never touched); an explicit project delete passes `None`. Claims already terminating are
/// skipped either way, so they are neither deleted again nor counted again.
fn claims_to_delete(
    claims: &[PersistentVolumeClaim],
    workspace: uuid::Uuid,
    project: uuid::Uuid,
    only_instance: Option<&str>,
) -> Vec<String> {
    claims
        .iter()
        .filter(|c| pvc_owner(c) == Some((workspace, project)) && !is_terminating(c))
        .filter(|c| only_instance.is_none_or(|i| has_instance(c, i)))
        .filter_map(|c| c.metadata.name.clone())
        .collect()
}

fn has_instance(pvc: &PersistentVolumeClaim, instance: &str) -> bool {
    pvc.metadata
        .labels
        .as_ref()
        .and_then(|l| l.get(LABEL_INSTANCE))
        .is_some_and(|v| v == &instance_label(instance))
}

pub(crate) fn is_our_pod_ref(r: &str) -> bool {
    r.strip_prefix(POD_PREFIX)
        .is_some_and(|h| h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// A Secret with the dbt labels but no Pod of the same name, older than `min_age`, is a leftover
/// (a crash between creating the Secret and the Pod, or a Pod deleted behind egret's back whose
/// owner-reference GC did not run). The age guard keeps a launch in flight, whose Secret exists a
/// moment before its Pod, from being removed.
fn orphan_secrets(
    secrets: &[Secret],
    pods: &[Pod],
    now: DateTime<Utc>,
    min_age: chrono::Duration,
) -> Vec<String> {
    secrets
        .iter()
        .filter_map(|s| {
            let name = s.metadata.name.as_deref()?;
            if !is_our_pod_ref(name) {
                return None;
            }
            if pods
                .iter()
                .any(|p| p.metadata.name.as_deref() == Some(name))
            {
                return None;
            }
            let created = s.metadata.creation_timestamp.as_ref()?.0;
            (now - created >= min_age).then(|| name.to_string())
        })
        .collect()
}

/// Rebuild how to reach a session pod found again after an egret restart. Refuses a pod that is
/// not Running and Ready, a Secret without the token, and a Pod or Secret that lacks egret's
/// labels.
/// Whether an object carries the labels egret puts on everything it creates for a session
/// (`app`, `managed-by` and the volume hash). A pod name alone is not proof of ownership.
pub(crate) fn is_egret_dbt(meta: &ObjectMeta) -> bool {
    let l = meta.labels.as_ref();
    let get = |k: &str| l.and_then(|l| l.get(k)).map(String::as_str);
    get("app") == Some(APP_LABEL)
        && get("managed-by") == Some("egret")
        && get(LABEL_VOLUME).is_some_and(|v| !v.is_empty())
}

/// Where an adopted mTLS pod is: its stable host name, its IP and the CA that signed it.
#[derive(Debug, PartialEq, Eq)]
struct AdoptedTls {
    host: String,
    ip: std::net::IpAddr,
    ca: uuid::Uuid,
}

/// `tls`: the CAs still trusted when mTLS is on (`dbt.k8s.tls`), else `None`. A pod is adopted
/// only if it matches the mode: a pod of an earlier egret (no certificate) under mTLS, a pod
/// whose CA is gone, or a TLS pod while mTLS is off, is refused so the caller stops it and the
/// session starts again.
fn adopt_from(
    pod: &Pod,
    secret: Option<&Secret>,
    tls: Option<&CaSet>,
) -> Result<(Adopted, Option<AdoptedTls>), String> {
    if !is_egret_dbt(&pod.metadata) {
        return Err("the pod is not an egret dbt session pod (labels do not match)".into());
    }
    if secret.is_some_and(|s| !is_egret_dbt(&s.metadata)) {
        return Err("the session Secret is not an egret dbt Secret (labels do not match)".into());
    }
    let ip = match pod_state(pod) {
        PodState::Ready(ip) => ip,
        PodState::Spawning => return Err("the dbt pod is not ready".into()),
        PodState::Failed(why) => return Err(why),
    };
    let key = |k: &str| {
        secret
            .and_then(|s| {
                s.data
                    .as_ref()
                    .and_then(|d| d.get(k))
                    .map(|b| String::from_utf8_lossy(&b.0).into_owned())
                    .or_else(|| s.string_data.as_ref().and_then(|d| d.get(k).cloned()))
            })
            .filter(|t| !t.is_empty())
    };
    let bearer = key("EGRET_DBT_TOKEN").ok_or("the session Secret is missing or has no token")?;
    // A pod from before the sidecar has no git token: it cannot serve git, so it is not adopted
    // (the caller stops it and the session starts again with a sidecar).
    let git_bearer = key("EGRET_GIT_TOKEN").ok_or("the session Secret has no git sidecar token")?;
    let ca_pem = key("ca.crt");
    let Some(set) = tls else {
        if ca_pem.is_some() {
            return Err("the pod serves mTLS but dbt.k8s.tls is off".into());
        }
        return Ok((
            Adopted {
                endpoint: format!("http://{ip}:{DBT_PORT}"),
                bearer,
                git_endpoint: format!("http://{ip}:{GITD_PORT}"),
                git_bearer,
                client: None,
            },
            None,
        ));
    };
    let ca_pem = ca_pem.ok_or("the pod was made without mTLS (an earlier egret)")?;
    let ca = set
        .matching(&ca_pem)
        .ok_or("the CA that signed this pod is no longer trusted")?;
    let ip: std::net::IpAddr = ip
        .parse()
        .map_err(|_| format!("pod IP {ip:?} is not an address"))?;
    let host = host_for(pod.metadata.name.as_deref().ok_or("the pod has no name")?);
    Ok((
        Adopted {
            endpoint: format!("https://{host}:{DBT_PORT}"),
            bearer,
            git_endpoint: format!("https://{host}:{GITD_PORT}"),
            git_bearer,
            client: None,
        },
        Some(AdoptedTls { host, ip, ca }),
    ))
}

pub struct KubernetesDbtLauncher {
    client: kube::Client,
    cfg: K8sDbtConfig,
    /// The internal CA; `Some` exactly when `cfg.tls`.
    pki: Option<std::sync::Arc<Pki>>,
}

impl KubernetesDbtLauncher {
    pub fn new(client: kube::Client, cfg: K8sDbtConfig, pki: Option<std::sync::Arc<Pki>>) -> Self {
        let pki = pki.filter(|_| cfg.tls);
        Self { client, cfg, pki }
    }

    fn pods(&self) -> Api<Pod> {
        Api::namespaced(self.client.clone(), &self.cfg.namespace)
    }

    fn secrets(&self) -> Api<Secret> {
        Api::namespaced(self.client.clone(), &self.cfg.namespace)
    }

    fn pvcs(&self) -> Api<PersistentVolumeClaim> {
        Api::namespaced(self.client.clone(), &self.cfg.namespace)
    }

    /// Every claim egret's dbt launcher made in the session namespace (by label).
    async fn managed_pvcs(&self) -> Result<Vec<PersistentVolumeClaim>, String> {
        let sel = format!("app={APP_LABEL},managed-by=egret");
        self.pvcs()
            .list(&ListParams::default().labels(&sel))
            .await
            .map(|l| l.items)
            .map_err(|e| api_err("list the working-copy volumes", e))
    }

    async fn delete_claims(
        &self,
        workspace: uuid::Uuid,
        project: uuid::Uuid,
        only_instance: Option<&str>,
    ) -> VolumeCleanup {
        let mut out = VolumeCleanup::default();
        let claims = match self.managed_pvcs().await {
            Ok(c) => c,
            Err(e) => {
                out.failed.push(e);
                return out;
            }
        };
        for name in claims_to_delete(&claims, workspace, project, only_instance) {
            match self.pvcs().delete(&name, &DeleteParams::default()).await {
                Ok(_) => out.removed += 1,
                Err(e) if is_status(&e, 404) => {}
                Err(e) => out.failed.push(format!("{name}: {}", api_err("delete", e))),
            }
        }
        out
    }

    async fn delete_pod_and_secret(&self, name: &str) {
        let _ = self.pods().delete(name, &DeleteParams::default()).await;
        let _ = self.secrets().delete(name, &DeleteParams::default()).await;
    }

    async fn ensure_pvc(&self, spec: &LaunchSpec) -> Result<(), String> {
        let name = pvc_name(&spec.volume_key);
        match self.pvcs().get(&name).await {
            Ok(_) => Ok(()),
            Err(e) if is_status(&e, 404) => {
                match self
                    .pvcs()
                    .create(&PostParams::default(), &build_pvc(spec, &self.cfg))
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(e) if is_status(&e, 409) => Ok(()), // another replica created it
                    Err(e) => Err(api_err("create the working-copy volume", e)),
                }
            }
            Err(e) => Err(api_err("read the working-copy volume", e)),
        }
    }

    /// A pod of an earlier session still holding this (ReadWriteOnce) volume cannot be live:
    /// egret starts one session per (workspace, project, user) at a time. Remove it, or the new
    /// pod would sit in ContainerCreating until the start timeout.
    async fn remove_stale_holders(&self, spec: &LaunchSpec) {
        let sel = format!(
            "app={APP_LABEL},managed-by=egret,{LABEL_VOLUME}={}",
            volume_hash(&spec.volume_key)
        );
        if let Ok(list) = self.pods().list(&ListParams::default().labels(&sel)).await {
            let mine = pod_name(spec);
            for p in list.items {
                if let Some(n) = p.metadata.name.filter(|n| *n != mine) {
                    tracing::warn!(pod = %n, "dbt: removing a stale pod that holds the volume");
                    self.delete_pod_and_secret(&n).await;
                }
            }
        }
    }

    /// Delete Secrets left behind without a Pod (see `orphan_secrets`). Best effort.
    async fn sweep_orphan_secrets(&self) {
        let sel = format!("app={APP_LABEL},managed-by=egret");
        let lp = ListParams::default().labels(&sel);
        let (Ok(secrets), Ok(pods)) = (self.secrets().list(&lp).await, self.pods().list(&lp).await)
        else {
            return;
        };
        for name in orphan_secrets(
            &secrets.items,
            &pods.items,
            Utc::now(),
            chrono::Duration::minutes(5),
        ) {
            tracing::warn!(secret = %name, "dbt: removing an orphan session Secret");
            let _ = self.secrets().delete(&name, &DeleteParams::default()).await;
        }
    }

    async fn create(
        &self,
        spec: &LaunchSpec,
        name: &str,
        tls: Option<&TlsFiles>,
    ) -> Result<(), String> {
        let secret = build_secret(spec, &self.cfg, tls);
        match self.secrets().create(&PostParams::default(), &secret).await {
            Ok(_) => {}
            Err(e) if is_status(&e, 409) => {
                // The name holds a session id that is unique per launch: a leftover. Replace it.
                let _ = self.secrets().delete(name, &DeleteParams::default()).await;
                self.secrets()
                    .create(&PostParams::default(), &secret)
                    .await
                    .map_err(|e| api_err("create the session Secret", e))?;
            }
            Err(e) => return Err(api_err("create the session Secret", e)),
        }
        let created = match self
            .pods()
            .create(&PostParams::default(), &build_pod(spec, &self.cfg))
            .await
        {
            Ok(p) => p,
            Err(e) => {
                self.delete_pod_and_secret(name).await;
                return Err(api_err("create the dbt pod", e));
            }
        };
        // The Pod owns the Secret from now on: deleting the Pod garbage-collects it.
        if let Some(uid) = created.metadata.uid {
            let owner = serde_json::json!({
                "metadata": { "ownerReferences": [OwnerReference {
                    api_version: "v1".into(),
                    kind: "Pod".into(),
                    name: name.to_string(),
                    uid,
                    block_owner_deletion: Some(true),
                    controller: None,
                }]}
            });
            if let Err(e) = self
                .secrets()
                .patch(name, &PatchParams::default(), &Patch::Merge(&owner))
                .await
            {
                tracing::warn!(error = %e, pod = name, "dbt: could not make the Pod own its Secret");
            }
        }
        Ok(())
    }
}

#[async_trait]
impl DbtSessionLauncher for KubernetesDbtLauncher {
    async fn preflight(&self) -> Result<(), String> {
        match &self.pki {
            Some(pki) => pki.refresh(false).await.active().map(|_| ()),
            None => Ok(()),
        }
    }

    fn max_session_age(&self) -> Option<Duration> {
        self.pki.as_ref().map(|_| MAX_SESSION_AGE)
    }

    async fn launch(&self, spec: &LaunchSpec) -> Result<Launched, String> {
        if spec.volume_key.is_empty() || spec.bearer.is_empty() || spec.git_bearer.is_empty() {
            return Err("invalid launch spec".into());
        }
        let name = pod_name(spec);
        // The certificate is made before the pod exists, so it names the stable host name; the
        // pod's IP is bound to that name below, once the pod runs.
        let tls = match &self.pki {
            Some(pki) => {
                let ca = pki.refresh(false).await.active()?;
                let leaf = ca.issue_server(&host_for(&name), LEAF_TTL)?;
                Some(TlsFiles {
                    ca_id: ca.id,
                    cert_pem: leaf.cert_pem.clone(),
                    key_pem: leaf.key_pem.clone(),
                    ca_pem: ca.cert_pem.clone(),
                })
            }
            None => None,
        };
        self.ensure_pvc(spec).await?;
        self.remove_stale_holders(spec).await;
        self.sweep_orphan_secrets().await;
        self.create(spec, &name, tls.as_ref()).await?;

        let deadline = tokio::time::Instant::now() + self.cfg.start_timeout;
        loop {
            match self.pods().get(&name).await {
                Ok(p) => match pod_state(&p) {
                    PodState::Ready(ip) => {
                        let volume_ref = pvc_name(&spec.volume_key);
                        let (Some(pki), Some(t)) = (&self.pki, &tls) else {
                            return Ok(Launched {
                                endpoint: format!("http://{ip}:{DBT_PORT}"),
                                git_endpoint: format!("http://{ip}:{GITD_PORT}"),
                                pod_ref: name,
                                volume_ref,
                                client: None,
                            });
                        };
                        let host = host_for(&name);
                        let bound = ip
                            .parse::<std::net::IpAddr>()
                            .map_err(|_| format!("pod IP {ip:?} is not an address"))
                            .map(|a| pki.dns.set(&host, a));
                        let client = match bound {
                            Ok(()) => pki.client_for(t.ca_id).await,
                            Err(e) => Err(e),
                        };
                        return match client {
                            Ok(c) => Ok(Launched {
                                endpoint: format!("https://{host}:{DBT_PORT}"),
                                git_endpoint: format!("https://{host}:{GITD_PORT}"),
                                pod_ref: name,
                                volume_ref,
                                client: Some(c),
                            }),
                            Err(e) => {
                                self.delete_pod_and_secret(&name).await;
                                pki.dns.forget(&host);
                                Err(e)
                            }
                        };
                    }
                    PodState::Spawning => {}
                    PodState::Failed(why) => {
                        self.delete_pod_and_secret(&name).await;
                        return Err(why);
                    }
                },
                Err(e) if is_status(&e, 404) => {} // created, not visible yet
                Err(e) => {
                    self.delete_pod_and_secret(&name).await;
                    return Err(api_err("read the dbt pod", e));
                }
            }
            if tokio::time::Instant::now() >= deadline {
                self.delete_pod_and_secret(&name).await;
                return Err(format!(
                    "the dbt pod was not ready within {}s",
                    self.cfg.start_timeout.as_secs()
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn stop(&self, pod_ref: &str) -> Result<(), String> {
        if !is_our_pod_ref(pod_ref) {
            return Err("not a dbt pod reference".into());
        }
        if let Some(pki) = &self.pki {
            pki.dns.forget(&host_for(pod_ref));
        }
        match self.pods().delete(pod_ref, &DeleteParams::default()).await {
            Ok(_) => {}
            Err(e) if is_status(&e, 404) => {}
            Err(e) => return Err(api_err("delete the dbt pod", e)),
        }
        // Owned by the Pod, but deleted explicitly in case the owner reference was never set.
        match self
            .secrets()
            .delete(pod_ref, &DeleteParams::default())
            .await
        {
            Ok(_) => {}
            Err(e) if is_status(&e, 404) => {}
            Err(e) => return Err(api_err("delete the session Secret", e)),
        }
        Ok(())
    }

    fn survives_restart(&self) -> bool {
        true
    }

    async fn delete_project_volumes(
        &self,
        workspace: uuid::Uuid,
        project: uuid::Uuid,
    ) -> VolumeCleanup {
        self.delete_claims(workspace, project, None).await
    }

    async fn delete_orphan_volumes(
        &self,
        workspace: uuid::Uuid,
        project: uuid::Uuid,
    ) -> VolumeCleanup {
        self.delete_claims(workspace, project, Some(&self.cfg.instance_id))
            .await
    }

    async fn volume_owners(&self) -> Result<Vec<(uuid::Uuid, uuid::Uuid)>, String> {
        let mut v: Vec<_> = self
            .managed_pvcs()
            .await?
            .iter()
            .filter(|c| !is_terminating(c) && has_instance(c, &self.cfg.instance_id))
            .filter_map(pvc_owner)
            .collect();
        v.sort();
        v.dedup();
        Ok(v)
    }

    async fn adopt(&self, pod_ref: &str) -> Result<Adopted, String> {
        if !is_our_pod_ref(pod_ref) {
            return Err("not a dbt pod reference".into());
        }
        let pod = self
            .pods()
            .get(pod_ref)
            .await
            .map_err(|e| api_err("read the dbt pod", e))?;
        let secret = match self.secrets().get(pod_ref).await {
            Ok(s) => Some(s),
            Err(e) if is_status(&e, 404) => None,
            Err(e) => return Err(api_err("read the session Secret", e)),
        };
        let set = match &self.pki {
            Some(pki) => Some(pki.refresh(false).await),
            None => None,
        };
        let (mut adopted, at) = adopt_from(&pod, secret.as_ref(), set.as_deref())?;
        if let (Some(pki), Some(at)) = (&self.pki, at) {
            pki.dns.set(&at.host, at.ip);
            adopted.client = Some(pki.client_for(at.ca).await?);
        }
        Ok(adopted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn spec() -> LaunchSpec {
        LaunchSpec {
            session_id: Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap(),
            volume_key: format!(
                "{}-{}-{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ),
            bearer: "s3cret-bearer-value".into(),
            git_bearer: "g1t-bearer-value".into(),
        }
    }

    fn cfg() -> K8sDbtConfig {
        K8sDbtConfig {
            namespace: "egret-dbt".into(),
            image: "ghcr.io/egret-data/egret-dbt:1".into(),
            image_pull_policy: "IfNotPresent".into(),
            pull_secret: None,
            cpu_request: "250m".into(),
            mem_request: "512Mi".into(),
            cpu_limit: "2".into(),
            mem_limit: "2Gi".into(),
            storage_class: None,
            pvc_size: "5Gi".into(),
            known_hosts_configmap: None,
            instance_id: "prod-egret".into(),
            start_timeout: Duration::from_secs(60),
            service_account: None,
            tls: false,
        }
    }

    fn json(v: &impl serde::Serialize) -> serde_json::Value {
        serde_json::to_value(v).unwrap()
    }

    /// F3: the job executor's pods never share the session pods' namespace.
    #[test]
    fn the_job_executor_gets_its_own_namespace_and_service_account() {
        let mut d = egret_config::DbtConfig::default();
        d.pod.namespace = "egret-dbt".into();
        d.job_namespace = "egret-dbt-jobs".into();
        d.job_service_account = "egret-dbt-job".into();
        let jobs = K8sDbtConfig::for_jobs(&d);
        assert_eq!(jobs.namespace, "egret-dbt-jobs");
        assert_eq!(jobs.service_account.as_deref(), Some("egret-dbt-job"));
        let sessions = K8sDbtConfig::from_dbt(&d);
        assert_eq!(sessions.namespace, "egret-dbt");
        assert_eq!(sessions.service_account, None);
        assert_eq!(jobs.image, sessions.image, "the same image and sizes");
    }

    #[test]
    fn names_are_dns_safe_and_stable() {
        let s = spec();
        assert_eq!(pod_name(&s), "dbt-s-11111111222233334444555555555555");
        let pvc = pvc_name(&s.volume_key);
        assert_eq!(pvc, pvc_name(&s.volume_key), "stable per volume key");
        assert_ne!(pvc, pvc_name("other-key"));
        assert!(pvc.len() <= 63);
        assert!(pvc
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        // The label value (the raw key is 98 characters) fits the 63-character limit.
        assert!(volume_hash(&s.volume_key).len() <= 63);
    }

    #[test]
    fn the_bearer_is_only_in_the_secret_and_reaches_the_container_by_reference() {
        let (s, c) = (spec(), cfg());
        let secret = build_secret(&s, &c, None);
        assert_eq!(
            secret.string_data.unwrap()["EGRET_DBT_TOKEN"],
            "s3cret-bearer-value"
        );
        let pod = json(&build_pod(&s, &c));
        let text = pod.to_string();
        assert!(
            !text.contains("s3cret-bearer-value"),
            "token in the pod spec"
        );
        let env = pod["spec"]["containers"][0]["env"].as_array().unwrap();
        let tok = env.iter().find(|e| e["name"] == "EGRET_DBT_TOKEN").unwrap();
        assert!(tok.get("value").is_none());
        assert_eq!(
            tok["valueFrom"]["secretKeyRef"]["name"],
            pod["metadata"]["name"]
        );
        assert_eq!(tok["valueFrom"]["secretKeyRef"]["optional"], false);
        // Neither the PVC nor any label or annotation carries it.
        assert!(!json(&build_pvc(&s, &c)).to_string().contains("s3cret"));
    }

    #[test]
    fn the_pod_is_hardened() {
        let pod = json(&build_pod(&spec(), &cfg()));
        let ps = &pod["spec"];
        assert_eq!(ps["restartPolicy"], "Never");
        assert_eq!(ps["automountServiceAccountToken"], false);
        assert_eq!(ps["enableServiceLinks"], false);
        let sc = &ps["securityContext"];
        assert_eq!(sc["runAsNonRoot"], true);
        assert_eq!(sc["runAsUser"], 1000);
        assert_eq!(sc["fsGroup"], 1000);
        assert_eq!(sc["seccompProfile"]["type"], "RuntimeDefault");
        for i in 0..2 {
            let c = &ps["containers"][i];
            let csc = &c["securityContext"];
            assert_eq!(csc["readOnlyRootFilesystem"], true, "{i}");
            assert_eq!(csc["allowPrivilegeEscalation"], false, "{i}");
            assert_eq!(csc["capabilities"]["drop"][0], "ALL", "{i}");
            assert!(csc["capabilities"].get("add").is_none(), "{i}");
            assert!(csc.get("privileged").is_none(), "{i}");
        }
        assert!(ps.get("hostNetwork").is_none());
        assert!(
            ps.get("shareProcessNamespace").is_none(),
            "separate PID namespaces"
        );
    }

    #[test]
    fn git_runs_in_a_sidecar_with_its_own_uid_and_the_credential_token_stays_there() {
        let (s, c) = (spec(), cfg());
        let pod = json(&build_pod(&s, &c));
        let cts = pod["spec"]["containers"].as_array().unwrap();
        let (dbt, git) = (&cts[0], &cts[1]);
        assert_eq!(
            (dbt["name"].as_str(), git["name"].as_str()),
            (Some("dbt"), Some("gitd"))
        );
        // another uid than dbt's (pod-level 1000), same group so the working copy is shared
        assert_eq!(git["securityContext"]["runAsUser"], 2000);
        assert_eq!(git["securityContext"]["runAsGroup"], 1000);
        assert_eq!(git["securityContext"]["runAsNonRoot"], true);
        assert!(
            dbt["securityContext"].get("runAsUser").is_none(),
            "dbt keeps the pod's 1000"
        );
        assert_eq!(
            git["args"],
            serde_json::json!(["python", "-m", "egret_dbt_server.gitd"])
        );
        let names = |c: &serde_json::Value| -> Vec<String> {
            c["env"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["name"].as_str().unwrap().to_string())
                .collect()
        };
        // each container references only its own secret key
        assert!(names(git).contains(&"EGRET_GIT_TOKEN".to_string()));
        assert!(!names(git).contains(&"EGRET_DBT_TOKEN".to_string()));
        assert!(names(dbt).contains(&"EGRET_DBT_TOKEN".to_string()));
        assert!(!names(dbt).contains(&"EGRET_GIT_TOKEN".to_string()));
        // the sidecar's scratch (ssh key files) is not mounted into dbt's container
        let mounted = |c: &serde_json::Value, v: &str| {
            c["volumeMounts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["name"] == v)
        };
        assert!(mounted(git, "gitd-tmp") && !mounted(dbt, "gitd-tmp"));
        assert!(mounted(git, "gitd-run") && mounted(dbt, "gitd-run"));
        // The mirror: gitd writes it, dbt only reads it, so dbt cannot plant config in it.
        assert!(mounted(git, "gitd-mirror") && mounted(dbt, "gitd-mirror"));
        let ro = |c: &serde_json::Value| {
            c["volumeMounts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"] == "gitd-mirror")
                .unwrap()["readOnly"]
                == true
        };
        assert!(ro(dbt) && !ro(git));
        assert!(mounted(git, "workspace") && mounted(dbt, "workspace"));
        // the git token is in the Secret next to the dbt one, never in the pod spec
        let secret = build_secret(&s, &c, None).string_data.unwrap();
        assert_eq!(secret["EGRET_GIT_TOKEN"], s.git_bearer);
        assert!(!pod.to_string().contains(&s.git_bearer));
        assert_eq!(git["readinessProbe"]["httpGet"]["port"], 8081);
    }

    #[test]
    fn labels_port_probe_and_resources() {
        let (s, c) = (spec(), cfg());
        let pod = json(&build_pod(&s, &c));
        assert_eq!(pod["metadata"]["labels"]["app"], "egret-dbt");
        assert_eq!(pod["metadata"]["labels"]["managed-by"], "egret");
        assert_eq!(pod["metadata"]["namespace"], "egret-dbt");
        assert_eq!(
            pod["metadata"]["annotations"]["egret.io/session"],
            s.session_id.to_string()
        );
        let ct = &pod["spec"]["containers"][0];
        assert_eq!(ct["ports"][0]["containerPort"], 8080);
        assert_eq!(ct["readinessProbe"]["httpGet"]["path"], "/healthz");
        assert_eq!(ct["readinessProbe"]["httpGet"]["port"], 8080);
        assert_eq!(ct["resources"]["requests"]["memory"], "512Mi");
        assert_eq!(ct["resources"]["limits"]["cpu"], "2");
        assert_eq!(ct["image"], "ghcr.io/egret-data/egret-dbt:1");
        let env: Vec<_> = ct["env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            env,
            [
                "EGRET_DBT_PORT",
                "EGRET_DBT_HOST",
                "EGRET_DBT_WORKSPACE",
                "EGRET_GITD_SOCKET",
                "EGRET_GITD_MIRROR",
                "EGRET_DBT_TOKEN"
            ]
        );
    }

    #[test]
    fn the_working_copy_is_a_pvc_the_pod_does_not_own() {
        let (s, mut c) = (spec(), cfg());
        c.storage_class = Some("fast-ssd".into());
        c.pvc_size = "20Gi".into();
        let pvc = json(&build_pvc(&s, &c));
        assert_eq!(pvc["metadata"]["name"], pvc_name(&s.volume_key));
        assert!(pvc["metadata"].get("ownerReferences").is_none());
        assert_eq!(pvc["spec"]["accessModes"][0], "ReadWriteOnce");
        assert_eq!(pvc["spec"]["storageClassName"], "fast-ssd");
        assert_eq!(pvc["spec"]["resources"]["requests"]["storage"], "20Gi");
        assert_eq!(
            pvc["metadata"]["annotations"]["egret.io/volume-key"],
            s.volume_key
        );
        // No class set = the cluster default (the field is omitted, not "").
        assert!(json(&build_pvc(&s, &cfg()))["spec"]
            .get("storageClassName")
            .is_none());

        let pod = json(&build_pod(&s, &c));
        let vols = pod["spec"]["volumes"].as_array().unwrap();
        let ws = vols.iter().find(|v| v["name"] == "workspace").unwrap();
        assert_eq!(
            ws["persistentVolumeClaim"]["claimName"],
            pvc_name(&s.volume_key)
        );
        let mounts = pod["spec"]["containers"][0]["volumeMounts"]
            .as_array()
            .unwrap();
        let paths: Vec<_> = mounts
            .iter()
            .map(|m| m["mountPath"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "/workspace",
                "/home/egret",
                "/tmp",
                "/run/egret-gitd",
                "/run/egret-mirror"
            ]
        );
        // Scratch dirs are bounded.
        for n in ["home", "tmp"] {
            let v = vols.iter().find(|v| v["name"] == n).unwrap();
            assert!(v["emptyDir"]["sizeLimit"].is_string(), "{n} unbounded");
        }
    }

    /// The sidecar copies a pushed bundle (at most `MAX_BUNDLE` in `gitd.py`, 1 GiB) into its
    /// scratch volume: a smaller `sizeLimit` would get the pod evicted mid-push.
    #[test]
    fn gitd_scratch_holds_the_largest_bundle_the_sidecar_accepts() {
        let py = include_str!("../../../dbt-image/egret_dbt_server/gitd.py");
        assert!(
            py.contains("MAX_BUNDLE = 1024 * 1024 * 1024"),
            "gitd.py MAX_BUNDLE changed: update GITD_TMP_LIMIT_MI with it"
        );
        let pod = json(&build_pod(&spec(), &cfg()));
        let v = pod["spec"]["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "gitd-tmp")
            .unwrap();
        let lim = v["emptyDir"]["sizeLimit"].as_str().unwrap();
        let mi: u64 = lim.strip_suffix("Mi").expect("Mi").parse().unwrap();
        assert!(
            mi >= 1024 + 64,
            "gitd-tmp {lim} cannot hold a 1 GiB bundle plus key files"
        );
    }

    fn pvc_of(key: &str, project_label: Option<&str>) -> PersistentVolumeClaim {
        let mut pvc = build_pvc(
            &LaunchSpec {
                volume_key: key.into(),
                ..spec()
            },
            &cfg(),
        );
        if project_label.is_none() {
            // A claim made before the project label existed.
            pvc.metadata.labels.as_mut().unwrap().remove(LABEL_PROJECT);
        }
        if let Some(l) = project_label {
            pvc.metadata
                .labels
                .as_mut()
                .unwrap()
                .insert(LABEL_PROJECT.into(), l.into());
        }
        pvc
    }

    fn real_key() -> (String, uuid::Uuid, uuid::Uuid) {
        let (w, p, u) = (
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
        );
        (
            format!("{}-{}-{}", w.simple(), p.simple(), u.simple()),
            w,
            p,
        )
    }

    #[test]
    fn a_new_claim_is_labelled_with_its_project() {
        let (k, w, p) = real_key();
        let pvc = json(&build_pvc(
            &LaunchSpec {
                volume_key: k,
                ..spec()
            },
            &cfg(),
        ));
        assert_eq!(
            pvc["metadata"]["labels"][LABEL_PROJECT],
            p.simple().to_string()
        );
        assert_eq!(
            pvc_owner(&serde_json::from_value(pvc).unwrap()),
            Some((w, p))
        );
    }

    #[test]
    fn an_older_unlabelled_claim_is_matched_by_its_recomputed_name() {
        let (k, w, p) = real_key();
        assert_eq!(pvc_owner(&pvc_of(&k, None)), Some((w, p)));
    }

    #[test]
    fn claims_egret_cannot_prove_it_made_are_never_matched() {
        let (k, _, p) = real_key();
        let other = uuid::Uuid::new_v4().simple().to_string();
        // Someone else's claim: no managed-by.
        let mut foreign = pvc_of(&k, None);
        foreign
            .metadata
            .labels
            .as_mut()
            .unwrap()
            .insert("managed-by".into(), "helm".into());
        assert_eq!(pvc_owner(&foreign), None);
        // The name is not the hash of the annotated key.
        let mut renamed = pvc_of(&k, None);
        renamed.metadata.name = Some("dbt-wc-0000000000000000000000000000000000000000".into());
        assert_eq!(pvc_owner(&renamed), None);
        // The label disagrees with the key.
        assert_eq!(pvc_owner(&pvc_of(&k, Some(&other))), None);
        assert_eq!(
            pvc_owner(&pvc_of(&k, Some(&p.simple().to_string()))).map(|x| x.1),
            Some(p)
        );
        // No annotation, or a key of another shape.
        let mut bare = pvc_of(&k, None);
        bare.metadata.annotations = None;
        assert_eq!(pvc_owner(&bare), None);
        assert_eq!(pvc_owner(&pvc_of("ws-proj-user", None)), None);
    }

    fn claim(key: &str, instance: Option<&str>, terminating: bool) -> PersistentVolumeClaim {
        let mut pvc = pvc_of(key, None);
        let labels = pvc.metadata.labels.as_mut().unwrap();
        labels.remove(LABEL_INSTANCE);
        if let Some(i) = instance {
            labels.insert(LABEL_INSTANCE.into(), instance_label(i));
        }
        if terminating {
            pvc.metadata.deletion_timestamp = Some(
                k8s_openapi::apimachinery::pkg::apis::meta::v1::Time(Utc::now()),
            );
        }
        pvc
    }

    #[test]
    fn a_new_claim_carries_this_installs_label() {
        let (k, _, _) = real_key();
        let v = json(&build_pvc(
            &LaunchSpec {
                volume_key: k,
                ..spec()
            },
            &cfg(),
        ));
        assert_eq!(v["metadata"]["labels"][LABEL_INSTANCE], "prod-egret");
    }

    #[test]
    fn instance_ids_become_valid_label_values() {
        assert_eq!(instance_label("egret-prod"), "egret-prod");
        for bad in ["", "-x", "x-", "a b", "ns/rel", &"a".repeat(64)] {
            let l = instance_label(bad);
            assert!(l.starts_with("h-") && l.len() == 26, "{bad}: {l}");
            assert_eq!(l, instance_label(bad), "stable");
        }
        assert_ne!(instance_label("a b"), instance_label("a  b"));
    }

    #[test]
    fn the_reaper_only_takes_claims_labelled_with_its_own_instance() {
        let (k, w, p) = real_key();
        let mine = claim(&k, Some("prod-egret"), false);
        let other = claim(&k, Some("staging-egret"), false);
        let old = claim(&k, None, false);
        let names =
            |c: &PersistentVolumeClaim, only| claims_to_delete(std::slice::from_ref(c), w, p, only);
        assert_eq!(names(&mine, Some("prod-egret")).len(), 1);
        assert!(
            names(&other, Some("prod-egret")).is_empty(),
            "another install's claim"
        );
        assert!(
            names(&old, Some("prod-egret")).is_empty(),
            "a claim with no instance label"
        );
        // An explicit project delete still removes the older, unlabelled claim.
        assert_eq!(names(&old, None).len(), 1);
        assert_eq!(names(&other, None).len(), 1);
        assert!(has_instance(&mine, "prod-egret") && !has_instance(&old, "prod-egret"));
    }

    #[test]
    fn a_claim_already_terminating_is_not_deleted_again() {
        let (k, w, p) = real_key();
        let dying = claim(&k, Some("prod-egret"), true);
        assert!(
            claims_to_delete(std::slice::from_ref(&dying), w, p, Some("prod-egret")).is_empty()
        );
        assert!(claims_to_delete(std::slice::from_ref(&dying), w, p, None).is_empty());
    }

    #[test]
    fn known_hosts_are_mounted_read_only_only_when_configured() {
        let s = spec();
        let none = json(&build_pod(&s, &cfg()));
        assert!(!none.to_string().contains("known_hosts"));
        let mut c = cfg();
        c.known_hosts_configmap = Some("egret-dbt-known-hosts".into());
        let pod = json(&build_pod(&s, &c));
        let v = pod["spec"]["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "known-hosts")
            .unwrap();
        assert_eq!(v["configMap"]["name"], "egret-dbt-known-hosts");
        assert_eq!(v["configMap"]["items"][0]["key"], "known_hosts");
        assert_eq!(v["configMap"]["optional"], false);
        // Only the git sidecar runs ssh, so only it gets the host keys.
        let m = pod["spec"]["containers"][1]["volumeMounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "known-hosts")
            .unwrap();
        assert_eq!(m["mountPath"], "/etc/egret-dbt");
        assert_eq!(m["readOnly"], true);
        assert!(!pod["spec"]["containers"][0]["volumeMounts"]
            .to_string()
            .contains("known-hosts"));
    }

    #[test]
    fn a_pull_secret_is_referenced_by_name() {
        let mut c = cfg();
        c.pull_secret = Some("ghcr-pull".into());
        let pod = json(&build_pod(&spec(), &c));
        assert_eq!(pod["spec"]["imagePullSecrets"][0]["name"], "ghcr-pull");
        assert!(json(&build_pod(&spec(), &cfg()))["spec"]
            .get("imagePullSecrets")
            .is_none());
    }

    #[test]
    fn stop_refuses_names_it_did_not_generate() {
        assert!(is_our_pod_ref("dbt-s-11111111222233334444555555555555"));
        for bad in [
            "",
            "kube-dns",
            "dbt-s-",
            "dbt-s-xyz",
            "dbt-wc-11111111222233334444555555555555",
            "dbt-s-11111111222233334444555555555555/../x",
        ] {
            assert!(!is_our_pod_ref(bad), "{bad}");
        }
    }

    fn status(v: serde_json::Value) -> Pod {
        serde_json::from_value(serde_json::json!({ "metadata": { "name": "p" }, "status": v }))
            .unwrap()
    }

    #[test]
    fn pod_states_from_the_cluster() {
        assert_eq!(
            pod_state(&status(serde_json::json!({ "phase": "Pending" }))),
            PodState::Spawning
        );
        let ready = status(serde_json::json!({
            "phase": "Running", "podIP": "10.0.0.7",
            "containerStatuses": [{ "name": "dbt", "ready": true, "image": "i", "imageID": "", "restartCount": 0, "state": { "running": {} } }, { "name": "gitd", "ready": true, "image": "i", "imageID": "", "restartCount": 0, "state": { "running": {} } }]
        }));
        assert_eq!(pod_state(&ready), PodState::Ready("10.0.0.7".into()));
        let not_ready = status(serde_json::json!({
            "phase": "Running", "podIP": "10.0.0.7",
            "containerStatuses": [{ "name": "dbt", "ready": false, "image": "i", "imageID": "", "restartCount": 0, "state": { "running": {} } }]
        }));
        assert_eq!(pod_state(&not_ready), PodState::Spawning);
        let pull = status(serde_json::json!({
            "phase": "Pending",
            "containerStatuses": [{ "name": "dbt", "ready": false, "image": "i", "imageID": "", "restartCount": 0, "state": { "waiting": { "reason": "ImagePullBackOff" } } }]
        }));
        assert!(matches!(pod_state(&pull), PodState::Failed(w) if w.contains("ImagePullBackOff")));
        let exited = status(serde_json::json!({
            "phase": "Failed",
            "containerStatuses": [{ "name": "dbt", "ready": false, "image": "i", "imageID": "", "restartCount": 0, "state": { "terminated": { "exitCode": 1 } } }]
        }));
        assert!(matches!(pod_state(&exited), PodState::Failed(w) if w.contains("status 1")));
        let deleting: Pod = serde_json::from_value(serde_json::json!({
            "metadata": { "name": "p", "deletionTimestamp": "2026-12-04T00:00:00Z" }
        }))
        .unwrap();
        assert!(matches!(pod_state(&deleting), PodState::Failed(_)));
    }

    fn egret_labels() -> serde_json::Value {
        serde_json::json!({ "app": "egret-dbt", "managed-by": "egret", LABEL_VOLUME: "abc" })
    }

    fn pod_ready(name: &str, ip: &str) -> Pod {
        serde_json::from_value(serde_json::json!({
            "metadata": { "name": name, "labels": egret_labels() },
            "status": { "phase": "Running", "podIP": ip,
              "containerStatuses": [{ "name": "dbt", "ready": true, "image": "i", "imageID": "", "restartCount": 0, "state": { "running": {} } }, { "name": "gitd", "ready": true, "image": "i", "imageID": "", "restartCount": 0, "state": { "running": {} } }] }
        })).unwrap()
    }

    fn secret_with(name: &str, token: Option<&str>, created: &str) -> Secret {
        serde_json::from_value(serde_json::json!({
            "metadata": { "name": name, "creationTimestamp": created, "labels": egret_labels() },
            "data": token.map(|t| serde_json::json!({
                "EGRET_DBT_TOKEN": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, t),
                "EGRET_GIT_TOKEN": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("git-{t}"))
            })).unwrap_or(serde_json::json!({}))
        })).unwrap()
    }

    const NAME: &str = "dbt-s-0123456789abcdef0123456789abcdef";

    #[test]
    fn a_ready_pod_with_its_secret_is_adopted() {
        let a = adopt_from(
            &pod_ready(NAME, "10.0.0.7"),
            Some(&secret_with(NAME, Some("tok"), "2026-12-04T00:00:00Z")),
            None,
        )
        .unwrap()
        .0;
        assert_eq!(a.endpoint, "http://10.0.0.7:8080");
        assert_eq!(a.bearer, "tok");
        assert_eq!(a.git_endpoint, "http://10.0.0.7:8081");
        assert_eq!(a.git_bearer, "git-tok");
    }

    #[test]
    fn a_pod_or_secret_without_egrets_labels_is_not_adopted() {
        let good_pod = pod_ready(NAME, "10.0.0.7");
        let good_secret = secret_with(NAME, Some("tok"), "2026-12-04T00:00:00Z");
        for bad in [
            serde_json::json!({}),
            serde_json::json!({ "app": "other", "managed-by": "egret", LABEL_VOLUME: "abc" }),
            serde_json::json!({ "app": "egret-dbt", "managed-by": "helm", LABEL_VOLUME: "abc" }),
            serde_json::json!({ "app": "egret-dbt", "managed-by": "egret" }),
        ] {
            let mut pod = good_pod.clone();
            pod.metadata.labels = serde_json::from_value(bad.clone()).unwrap();
            assert!(
                adopt_from(&pod, Some(&good_secret), None).is_err(),
                "pod {bad}"
            );
            let mut sec = good_secret.clone();
            sec.metadata.labels = serde_json::from_value(bad.clone()).unwrap();
            assert!(
                adopt_from(&good_pod, Some(&sec), None).is_err(),
                "secret {bad}"
            );
        }
    }

    #[test]
    fn a_pod_is_ready_only_when_the_sidecar_is_too_and_one_without_a_git_token_is_not_adopted() {
        let only_dbt: Pod = status(serde_json::json!({
            "phase": "Running", "podIP": "10.0.0.7",
            "containerStatuses": [{ "name": "dbt", "ready": true, "image": "i", "imageID": "", "restartCount": 0, "state": { "running": {} } }]
        }));
        assert_eq!(pod_state(&only_dbt), PodState::Spawning);
        // a pod made before the sidecar existed: its Secret has no git token
        let old: Secret = serde_json::from_value(serde_json::json!({
            "metadata": { "name": NAME, "labels": egret_labels() },
            "data": { "EGRET_DBT_TOKEN": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "tok") }
        })).unwrap();
        let err = adopt_from(&pod_ready(NAME, "10.0.0.7"), Some(&old), None).unwrap_err();
        assert!(err.contains("git sidecar"), "{err}");
    }

    #[test]
    fn a_pod_that_is_not_ready_or_has_no_token_is_not_adopted() {
        let s = secret_with(NAME, Some("tok"), "2026-12-04T00:00:00Z");
        let pending: Pod = status(serde_json::json!({ "phase": "Pending" }));
        assert!(adopt_from(&pending, Some(&s), None).is_err());
        assert!(adopt_from(&pod_ready(NAME, "10.0.0.7"), None, None).is_err());
        assert!(adopt_from(
            &pod_ready(NAME, "10.0.0.7"),
            Some(&secret_with(NAME, None, "2026-12-04T00:00:00Z")),
            None
        )
        .is_err());
    }

    #[test]
    fn only_old_secrets_without_a_pod_are_orphans() {
        let now: DateTime<Utc> = "2026-12-04T12:00:00Z".parse().unwrap();
        let other = "dbt-s-ffffffffffffffffffffffffffffffff";
        let old = secret_with(NAME, Some("t"), "2026-12-04T11:00:00Z");
        let fresh = secret_with(other, Some("t"), "2026-12-04T11:59:00Z");
        let min = chrono::Duration::minutes(5);
        assert_eq!(
            orphan_secrets(&[old.clone(), fresh.clone()], &[], now, min),
            vec![NAME.to_string()]
        );
        // a pod of the same name keeps its secret
        assert!(orphan_secrets(&[old], &[pod_ready(NAME, "10.0.0.7")], now, min).is_empty());
        // a foreign name is never touched
        let foreign = secret_with("something-else", Some("t"), "2026-12-04T01:00:00Z");
        assert!(orphan_secrets(&[foreign], &[], now, min).is_empty());
    }

    fn tls_cfg() -> K8sDbtConfig {
        K8sDbtConfig { tls: true, ..cfg() }
    }

    fn tls_files() -> TlsFiles {
        let (ca, key) = egret_dbt::pki::Ca::generate().unwrap();
        let ca = egret_dbt::pki::Ca::load(ca.id, &ca.cert_pem, &key).unwrap();
        let leaf = ca.issue_server(&host_for(NAME), LEAF_TTL).unwrap();
        TlsFiles {
            ca_id: ca.id,
            cert_pem: leaf.cert_pem.clone(),
            key_pem: leaf.key_pem.clone(),
            ca_pem: ca.cert_pem.clone(),
        }
    }

    fn name_spec() -> LaunchSpec {
        LaunchSpec {
            session_id: Uuid::parse_str("01234567-89ab-cdef-0123-456789abcdef").unwrap(),
            ..spec()
        }
    }

    #[test]
    fn with_tls_the_secret_carries_the_certificate_and_the_pod_mounts_only_those_files() {
        let (s, c, t) = (name_spec(), tls_cfg(), tls_files());
        let secret = build_secret(&s, &c, Some(&t));
        let d = secret.string_data.unwrap();
        for k in [
            "tls.crt",
            "tls.key",
            "ca.crt",
            "EGRET_DBT_TOKEN",
            "EGRET_GIT_TOKEN",
        ] {
            assert!(d.contains_key(k), "{k}");
        }
        assert_eq!(
            secret.metadata.annotations.unwrap()[ANN_CA],
            t.ca_id.to_string()
        );
        let pod = json(&build_pod(&s, &c));
        let vol = pod["spec"]["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "tls")
            .unwrap();
        assert_eq!(vol["secret"]["secretName"], NAME);
        let files: Vec<_> = vol["secret"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            files,
            ["tls.crt", "tls.key", "ca.crt"],
            "never the bearer keys"
        );
        assert_eq!(vol["secret"]["defaultMode"], 0o440);
        for ct in pod["spec"]["containers"].as_array().unwrap() {
            let m = ct["volumeMounts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"] == "tls")
                .unwrap();
            assert_eq!(
                (m["mountPath"].as_str(), m["readOnly"].as_bool()),
                (Some("/etc/egret-tls"), Some(true))
            );
            let env: Vec<_> = ct["env"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["name"] == "EGRET_DBT_TLS_DIR")
                .collect();
            assert_eq!(env.len(), 1, "{}", ct["name"]);
            // The kubelet has no client certificate: a port check, not an HTTP one.
            assert!(ct["readinessProbe"]["httpGet"].is_null());
            assert!(ct["readinessProbe"]["tcpSocket"]["port"].is_number());
        }
    }

    #[test]
    fn without_tls_the_pod_is_as_before() {
        let pod = json(&build_pod(&name_spec(), &cfg()));
        assert!(!pod.to_string().contains("egret-tls"));
        assert!(!pod.to_string().contains("EGRET_DBT_TLS_DIR"));
        assert_eq!(
            pod["spec"]["containers"][0]["readinessProbe"]["httpGet"]["port"],
            8080
        );
        let d = build_secret(&name_spec(), &cfg(), None)
            .string_data
            .unwrap();
        assert!(!d.contains_key("tls.key"));
    }

    fn tls_secret(ca_pem: &str) -> Secret {
        let mut s = secret_with(NAME, Some("tok"), "2026-12-04T00:00:00Z");
        s.string_data = Some(BTreeMap::from([("ca.crt".to_string(), ca_pem.to_string())]));
        s
    }

    fn trusted(t: &TlsFiles) -> CaSet {
        CaSet {
            cas: vec![egret_dbt::pki::LoadedCa {
                id: t.ca_id,
                cert_pem: t.ca_pem.clone(),
                retired_at: None,
                signer: Err("not needed".into()),
            }],
            unavailable: None,
        }
    }

    #[test]
    fn an_mtls_pod_is_adopted_by_its_stable_host_name_when_its_ca_is_still_trusted() {
        let t = tls_files();
        let mut sec = secret_with(NAME, Some("tok"), "2026-12-04T00:00:00Z");
        sec.data.as_mut().unwrap().insert(
            "ca.crt".into(),
            k8s_openapi::ByteString(t.ca_pem.clone().into_bytes()),
        );
        let (a, at) =
            adopt_from(&pod_ready(NAME, "10.0.0.7"), Some(&sec), Some(&trusted(&t))).unwrap();
        assert_eq!(a.endpoint, format!("https://{NAME}.egret.internal:8080"));
        assert_eq!(
            a.git_endpoint,
            format!("https://{NAME}.egret.internal:8081")
        );
        let at = at.unwrap();
        assert_eq!((at.ip.to_string().as_str(), at.ca), ("10.0.0.7", t.ca_id));
    }

    #[test]
    fn a_pod_that_does_not_match_the_tls_mode_or_the_trusted_cas_is_not_adopted() {
        let t = tls_files();
        let other = tls_files();
        let pod = pod_ready(NAME, "10.0.0.7");
        // mTLS on, pod from an earlier egret (no certificate).
        let plain = secret_with(NAME, Some("tok"), "2026-12-04T00:00:00Z");
        let e = adopt_from(&pod, Some(&plain), Some(&trusted(&t))).unwrap_err();
        assert!(e.contains("without mTLS"), "{e}");
        // mTLS on, signed by a CA that is no longer trusted.
        let e = adopt_from(&pod, Some(&tls_secret(&other.ca_pem)), Some(&trusted(&t))).unwrap_err();
        assert!(e.contains("no longer trusted"), "{e}");
        // mTLS off, but the pod serves TLS only.
        let e = adopt_from(&pod, Some(&tls_secret(&t.ca_pem)), None).unwrap_err();
        assert!(e.contains("dbt.k8s.tls is off"), "{e}");
    }
}
