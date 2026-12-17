//! Fakes and the session rig shared by the session test binaries.
use super::{engine, Fixture, Studio, User};
use axum::http::StatusCode;
use egret_dbt::{
    Adopted, DbtSessionLauncher, LaunchSpec, Launched, PersonalSchemaProvisioner, ProvisionRequest,
    VolumeCleanup,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

/// A pod that answers every call with `200 {"cloned": true}` (`/init`, the sidecar's `/grants`,
/// whatever else). A ready session clones its working copy on its own (#1172), so a launcher
/// without an endpoint still needs something to talk to; the clone then takes the production path
/// instead of failing against a closed port and taking the session down with it.
fn stub_pod() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the stub pod");
    l.set_nonblocking(true).unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(|| async {
        axum::Json(serde_json::json!({"cloned": true, "dbt_version": "1.10.23"}))
    });
    tokio::spawn(async move {
        let l = tokio::net::TcpListener::from_std(l).unwrap();
        axum::serve(l, app).await.unwrap();
    });
    url
}

#[derive(Default)]
pub struct FakeLauncher {
    pub launches: AtomicUsize,
    pub stops: Mutex<Vec<String>>,
    /// While set, `launch` waits for it (a slow pod).
    pub gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    pub fail: bool,
    /// While true, `stop` fails (the pod cannot be killed).
    pub stop_fails: std::sync::atomic::AtomicBool,
    pub survives: bool,
    /// Where the "pod" listens; defaults to a stub that answers every call 200.
    pub endpoint: Mutex<Option<String>>,
    /// When set, the "pod" is a TLS server on this local port: the launch returns a TLS route
    /// (`https://dbt-s-<session>...:port`, pinned to 127.0.0.1), as a real TLS pod would.
    pub tls_port: Mutex<Option<u16>>,
    /// The bearer of the latest launch.
    pub bearer: Mutex<Option<String>>,
    /// The dbt version of every launch.
    pub versions: Mutex<Vec<String>>,
    /// The git sidecar's bearer of the latest launch.
    pub git_bearer: Mutex<Option<String>>,
    /// While true, `adopt` fails (the pod is gone or not ready after a restart).
    pub adopt_fails: bool,
    /// How many times `adopt` was called.
    pub adopts: AtomicUsize,
    /// Working copies the fake holds, as (workspace, project) per user.
    pub volumes: Mutex<Vec<(Uuid, Uuid)>>,
    /// Every `delete_project_volumes` call.
    pub volume_deletes: Mutex<Vec<(Uuid, Uuid)>>,
    /// While true, removing a working copy fails.
    pub volume_delete_fails: std::sync::atomic::AtomicBool,
    /// While set for a pod, `adopt` of that pod waits for it (a slow cluster call).
    pub adopt_gate: Mutex<Option<(String, Arc<tokio::sync::Notify>)>>,
}

#[async_trait::async_trait]
impl DbtSessionLauncher for FakeLauncher {
    async fn launch(&self, spec: &LaunchSpec) -> Result<Launched, String> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        self.versions.lock().unwrap().push(spec.dbt_version.clone());
        let gate = self.gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.notified().await;
        }
        if self.fail {
            return Err("image pull failed".into());
        }
        assert_eq!(spec.bearer.len(), 64, "a 32-byte random bearer");
        assert_eq!(spec.git_bearer.len(), 64, "a 32-byte random git bearer");
        assert_ne!(
            spec.bearer, spec.git_bearer,
            "the sidecar has its own secret"
        );
        *self.git_bearer.lock().unwrap() = Some(spec.git_bearer.clone());
        *self.bearer.lock().unwrap() = Some(spec.bearer.clone());
        let endpoint = self
            .endpoint
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(stub_pod);
        let tls_port = *self.tls_port.lock().unwrap();
        let (endpoint, tls) = match tls_port {
            Some(port) => {
                let host = egret_dbt::tls::host_for(spec.session_id);
                let route = egret_dbt::tls::TlsRoute {
                    host: host.clone(),
                    ip: "127.0.0.1".parse().unwrap(),
                    not_after: chrono::Utc::now() + chrono::Duration::hours(72),
                };
                (egret_dbt::tls::url(&host, port), Some(route))
            }
            None => (endpoint, None),
        };
        Ok(Launched {
            // the fake pod answers the sidecar's routes too
            git_endpoint: endpoint.clone(),
            endpoint,
            pod_ref: format!("pod-{}", spec.session_id),
            volume_ref: format!("vol-{}", spec.volume_key),
            tls,
        })
    }
    async fn stop(&self, pod_ref: &str) -> Result<(), String> {
        if self.stop_fails.load(Ordering::SeqCst) {
            return Err("api server unreachable".into());
        }
        self.stops.lock().unwrap().push(pod_ref.to_string());
        Ok(())
    }
    fn survives_restart(&self) -> bool {
        self.survives
    }
    async fn delete_project_volumes(&self, ws: Uuid, project: Uuid) -> VolumeCleanup {
        self.volume_deletes.lock().unwrap().push((ws, project));
        let mut v = self.volumes.lock().unwrap();
        let n = v.iter().filter(|x| **x == (ws, project)).count();
        if self.volume_delete_fails.load(Ordering::SeqCst) {
            return VolumeCleanup {
                removed: 0,
                failed: vec!["storage api unreachable".into(); n],
            };
        }
        v.retain(|x| *x != (ws, project));
        VolumeCleanup {
            removed: n,
            failed: vec![],
        }
    }
    async fn volume_owners(&self) -> Result<Vec<(Uuid, Uuid)>, String> {
        let mut v = self.volumes.lock().unwrap().clone();
        v.sort();
        v.dedup();
        Ok(v)
    }
    async fn adopt(&self, pod_ref: &str) -> Result<Adopted, String> {
        self.adopts.fetch_add(1, Ordering::SeqCst);
        let gate = self
            .adopt_gate
            .lock()
            .unwrap()
            .clone()
            .filter(|(p, _)| p == pod_ref);
        if let Some((_, g)) = gate {
            g.notified().await;
        }
        if self.adopt_fails {
            return Err(format!("{pod_ref}: not found"));
        }
        let endpoint = self.endpoint.lock().unwrap().clone();
        let endpoint = endpoint.unwrap_or_else(|| "http://adopted.invalid:8080".into());
        Ok(Adopted {
            git_endpoint: endpoint.clone(),
            endpoint,
            bearer: "adopted-bearer".into(),
            git_bearer: "adopted-git-bearer".into(),
            tls: None,
        })
    }
}

pub struct Prov {
    pub fail: bool,
    /// Set before a start to make the grant task panic after the pod exists.
    pub panics: std::sync::atomic::AtomicBool,
    pub seen: Mutex<Vec<ProvisionRequest>>,
    /// Every `revoke` call, and whether the next ones should fail.
    pub revoked: Mutex<Vec<ProvisionRequest>>,
    pub revoke_fails: std::sync::atomic::AtomicBool,
    /// Every `revoke_for_removed_user` call: (user, catalog, schema).
    pub removed: Mutex<Vec<(Uuid, String, String)>>,
}

#[async_trait::async_trait]
impl PersonalSchemaProvisioner for Prov {
    async fn provision(&self, req: &ProvisionRequest) -> Result<(), String> {
        self.seen.lock().unwrap().push(req.clone());
        if self.panics.load(Ordering::SeqCst) {
            panic!("provisioner bug");
        }
        if self.fail {
            Err("grant refused".into())
        } else {
            Ok(())
        }
    }

    async fn revoke(&self, req: &ProvisionRequest) -> Result<bool, String> {
        self.revoked.lock().unwrap().push(req.clone());
        if self.revoke_fails.load(Ordering::SeqCst) {
            Err("engine unreachable".into())
        } else {
            Ok(true)
        }
    }

    async fn revoke_for_removed_user(
        &self,
        user: Uuid,
        catalog: &str,
        schema: &str,
    ) -> Result<Option<usize>, String> {
        self.removed
            .lock()
            .unwrap()
            .push((user, catalog.into(), schema.into()));
        if self.revoke_fails.load(Ordering::SeqCst) {
            Err("engine unreachable".into())
        } else {
            Ok(Some(1))
        }
    }
}

pub struct Rig {
    pub fx: Fixture,
    pub launcher: Arc<FakeLauncher>,
    pub prov: Arc<Prov>,
    pub dev: User,
    pub project: Uuid,
}

pub async fn rig_with(launcher: FakeLauncher, prov_fail: bool, mechanism: &str) -> Rig {
    let launcher = Arc::new(launcher);
    let prov = Arc::new(Prov {
        fail: prov_fail,
        panics: Default::default(),
        seen: Mutex::new(vec![]),
        revoked: Mutex::new(vec![]),
        revoke_fails: Default::default(),
        removed: Mutex::new(vec![]),
    });
    let fx = Fixture::with_studio(Some(Studio {
        launcher: launcher.clone(),
        provisioner: prov.clone(),
        idle: Duration::from_secs(3600),
    }))
    .await;
    fx.set_feature(true).await;
    let admin = fx.member("dbt_secret_manager").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some(mechanism), 1).await;
    let body = json!({
        "name": "Shop",
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &body.to_string())
        .await;
    // A non-Ranger engine cannot even create a project; those tests make it Ranger first and
    // flip the profile afterwards.
    let project = if s == StatusCode::CREATED {
        p["id"].as_str().unwrap().parse().unwrap()
    } else {
        let ranger = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
        let b = json!({"name":"Shop","repo_url":"https://git.example.test:1/acme/shop.git",
                       "engine_database_id": ranger,"dev_catalog":"dbt_dev"});
        let (s, p) = fx
            .send_json("POST", "/projects", Some(&admin), true, &b.to_string())
            .await;
        assert_eq!(s, StatusCode::CREATED, "{p}");
        p["id"].as_str().unwrap().parse().unwrap()
    };
    let dev = fx.member("ws_editor").await;
    Rig {
        fx,
        launcher,
        prov,
        dev,
        project,
    }
}

pub async fn rig() -> Rig {
    rig_with(FakeLauncher::default(), false, "ranger").await
}

impl Rig {
    pub fn path(&self) -> String {
        format!("/projects/{}/session", self.project)
    }
    pub async fn start(&self, who: &User) -> (StatusCode, Value) {
        self.fx.send("POST", &self.path(), Some(who), true).await
    }
    pub async fn get(&self, who: &User) -> (StatusCode, Value) {
        self.fx.send("GET", &self.path(), Some(who), false).await
    }
    pub async fn stop(&self, who: &User) -> (StatusCode, Value) {
        self.fx.send("DELETE", &self.path(), Some(who), true).await
    }
    /// Poll until the session leaves `starting`/`provisioning`.
    pub async fn settle(&self, who: &User) -> Value {
        for _ in 0..200 {
            let (s, v) = self.get(who).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            if !matches!(v["state"].as_str(), Some("starting" | "provisioning")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("session never settled");
    }
}
