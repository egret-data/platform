//! The session state machine: `starting -> provisioning -> ready -> stopping -> stopped`, and
//! `failed` from any step before `ready`.
//!
//! Every transition is a compare-and-set on the row, so a stop racing a start cannot be
//! overwritten: the loser notices (`false`) and cleans up its own pod. A session belongs to one
//! (user, project); lookups always carry both, so another user's session is simply absent.

use egret_core::{Error, Result};
use egret_dbt_api::{DbtProjectDto, DbtSessionDto, DbtSessionState as S};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

use crate::launcher::{
    DbtSessionLauncher, LaunchSpec, PersonalSchemaProvisioner, ProvisionRequest,
};
use crate::session_store::{is_live, SessionRecord, SessionRepo};

/// How the server reaches a running session server. Held in memory only.
#[derive(Clone)]
pub struct Runtime {
    pub endpoint: String,
    pub bearer: String,
}

pub struct SessionManager {
    repo: SessionRepo,
    launcher: Arc<dyn DbtSessionLauncher>,
    provisioner: Arc<dyn PersonalSchemaProvisioner>,
    idle: Duration,
    provision_timeout: Duration,
    runtimes: Mutex<HashMap<Uuid, Runtime>>,
}

/// Why a start stopped before `ready`; stored in the row, so it must not carry secrets.
fn clip(msg: &str) -> String {
    msg.chars().take(300).collect()
}

/// `dbt_<local part of the email>`, restricted to what a Trino schema name can hold.
pub fn schema_base(email: &str) -> String {
    let local = email.split('@').next().unwrap_or_default();
    let clean: String = local
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_matches('_');
    format!("dbt_{}", if clean.is_empty() { "user" } else { clean })
}

impl SessionManager {
    pub fn new(
        repo: SessionRepo,
        launcher: Arc<dyn DbtSessionLauncher>,
        provisioner: Arc<dyn PersonalSchemaProvisioner>,
        idle: Duration,
        provision_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            repo,
            launcher,
            provisioner,
            idle,
            provision_timeout,
            runtimes: Mutex::new(HashMap::new()),
        })
    }

    pub fn runtime(&self, session: Uuid) -> Option<Runtime> {
        self.runtimes.lock().unwrap().get(&session).cloned()
    }

    /// The caller's newest session for the project.
    pub async fn current(&self, project: Uuid, user: Uuid) -> Result<Option<DbtSessionDto>> {
        Ok(self.repo.latest(project, user).await?.map(|r| r.dto))
    }

    /// Idempotent: returns the live session, or starts one. The pod comes up in the background;
    /// poll `current` for `ready`.
    pub async fn start(
        self: &Arc<Self>,
        ws: Uuid,
        project: &DbtProjectDto,
        user: Uuid,
        email: &str,
    ) -> Result<DbtSessionDto> {
        if let Some(r) = self.repo.latest(project.id, user).await? {
            if is_live(r.dto.state) {
                return Ok(r.dto);
            }
        }
        let mut schema = schema_base(email);
        if self.repo.schema_taken_by_other(&schema, user).await? {
            // Two emails can sanitise to one name; a shared schema would share the grant.
            schema = format!("{schema}_{}", &user.simple().to_string()[..6]);
        }
        let rec = match self.repo.insert(project.id, user, &schema).await? {
            Some(r) => r,
            // Lost a race with a concurrent start: that one is the session.
            None => {
                return self
                    .repo
                    .latest(project.id, user)
                    .await?
                    .map(|r| r.dto)
                    .ok_or_else(|| Error::Internal(anyhow::anyhow!("session vanished")))
            }
        };
        let dto = rec.dto.clone();
        let this = Arc::clone(self);
        let req = ProvisionRequest {
            workspace_id: ws,
            user_id: user,
            engine_database_id: project.engine_database_id,
            catalog: project.dev_catalog.clone(),
            schema,
        };
        let volume_key = format!("{}-{}-{}", ws.simple(), project.id.simple(), user.simple());
        tokio::spawn(async move { this.bring_up(rec, volume_key, req).await });
        Ok(dto)
    }

    async fn fail(&self, id: Uuid, pod: Option<&str>, why: &str) {
        if let Some(p) = pod {
            let _ = self.launcher.stop(p).await;
        }
        self.runtimes.lock().unwrap().remove(&id);
        let _ = self
            .repo
            .transition(
                id,
                &[S::Starting, S::Provisioning],
                S::Failed,
                Some(&clip(why)),
            )
            .await;
    }

    async fn bring_up(&self, rec: SessionRecord, volume_key: String, req: ProvisionRequest) {
        let id = rec.dto.id;
        let bearer = random_token();
        let spec = LaunchSpec {
            session_id: id,
            volume_key,
            bearer: bearer.clone(),
        };
        let launched = match self.launcher.launch(&spec).await {
            Ok(l) => l,
            Err(e) => return self.fail(id, None, &e).await,
        };
        if self
            .repo
            .set_pod(id, &launched.pod_ref, &launched.volume_ref)
            .await
            .is_err()
        {
            return self
                .fail(id, Some(&launched.pod_ref), "cannot record the pod")
                .await;
        }
        self.runtimes.lock().unwrap().insert(
            id,
            Runtime {
                endpoint: launched.endpoint.clone(),
                bearer,
            },
        );
        // Stopped while the pod was coming up: nobody wants it.
        match self
            .repo
            .transition(id, &[S::Starting], S::Provisioning, None)
            .await
        {
            Ok(true) => {}
            _ => return self.abandon(id, &launched.pod_ref).await,
        }
        let provisioned =
            tokio::time::timeout(self.provision_timeout, self.provisioner.provision(&req))
                .await
                .unwrap_or_else(|_| {
                    Err("personal schema grant did not become effective in time".into())
                });
        if let Err(e) = provisioned {
            return self.fail(id, Some(&launched.pod_ref), &e).await;
        }
        match self
            .repo
            .transition(id, &[S::Provisioning], S::Ready, None)
            .await
        {
            Ok(true) => {}
            _ => self.abandon(id, &launched.pod_ref).await,
        }
    }

    /// The session left the start path (stopped meanwhile): kill the pod and settle the row.
    async fn abandon(&self, id: Uuid, pod: &str) {
        let _ = self.launcher.stop(pod).await;
        self.runtimes.lock().unwrap().remove(&id);
        let _ = self
            .repo
            .transition(id, &[S::Stopping], S::Stopped, None)
            .await;
    }

    /// Stop the caller's live session; `None` when the caller has none. Idempotent on a session
    /// that is already stopped. The working copy stays.
    pub async fn stop(&self, project: Uuid, user: Uuid) -> Result<Option<DbtSessionDto>> {
        let Some(rec) = self.repo.latest(project, user).await? else {
            return Ok(None);
        };
        if !is_live(rec.dto.state) {
            return Ok(Some(rec.dto));
        }
        self.stop_record(&rec).await?;
        Ok(self.repo.get(rec.dto.id).await?.map(|r| r.dto))
    }

    async fn stop_record(&self, rec: &SessionRecord) -> Result<()> {
        let id = rec.dto.id;
        let moved = self
            .repo
            .transition(
                id,
                &[S::Starting, S::Provisioning, S::Ready],
                S::Stopping,
                None,
            )
            .await?;
        if !moved {
            return Ok(());
        }
        // Re-read: `pod_ref` is set by the start path, which may have finished since `rec`.
        let pod = self.repo.get(id).await?.and_then(|r| r.pod_ref);
        if let Some(p) = pod {
            self.launcher
                .stop(&p)
                .await
                .map_err(|e| Error::Internal(anyhow::anyhow!(e)))?;
            self.runtimes.lock().unwrap().remove(&id);
            self.repo
                .transition(id, &[S::Stopping], S::Stopped, None)
                .await?;
        }
        // No pod yet: the start path sees the CAS fail and calls `abandon`, which settles it.
        Ok(())
    }

    /// Stop every live session of a project (project delete).
    pub async fn stop_project(&self, project: Uuid) -> Result<()> {
        for rec in self.repo.live_for_project(project).await? {
            self.stop_record(&rec).await?;
        }
        Ok(())
    }

    /// Stop sessions idle longer than the configured time; returns how many.
    pub async fn reap_idle(&self) -> Result<usize> {
        let cutoff = chrono::Utc::now()
            - chrono::Duration::from_std(self.idle).unwrap_or(chrono::Duration::hours(1));
        let mut n = 0;
        for (_, rec) in self.repo.idle_before(cutoff).await? {
            if self.stop_record(&rec).await.is_ok() {
                n += 1;
            }
        }
        Ok(n)
    }

    /// Startup: sessions of a previous process whose pod this launcher cannot adopt are failed,
    /// not left "ready" with no way to reach them.
    pub async fn reconcile(&self) -> Result<usize> {
        if self.launcher.survives_restart() {
            return Ok(0);
        }
        let mut n = 0;
        for rec in self.repo.all_live().await? {
            if let Some(p) = &rec.pod_ref {
                let _ = self.launcher.stop(p).await;
            }
            let moved = self
                .repo
                .transition(
                    rec.dto.id,
                    &[S::Starting, S::Provisioning, S::Ready, S::Stopping],
                    S::Failed,
                    Some("egret restarted; start the session again"),
                )
                .await?;
            n += usize::from(moved);
        }
        Ok(n)
    }

    pub async fn touch(&self, id: Uuid) -> Result<()> {
        self.repo.touch(id).await
    }
}

fn random_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Dev wiring: the operator granted the personal schema out of band, so there is nothing to
/// apply. Real provisioning (perm grant + Ranger refresh) replaces this.
pub struct ExternallyGrantedProvisioner;

#[async_trait::async_trait]
impl PersonalSchemaProvisioner for ExternallyGrantedProvisioner {
    async fn provision(&self, _req: &ProvisionRequest) -> std::result::Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_names_are_trino_safe() {
        assert_eq!(schema_base("Alice@x.io"), "dbt_alice");
        assert_eq!(schema_base("a.b-c+d@x.io"), "dbt_a_b_c_d");
        assert_eq!(schema_base("..@x"), "dbt_user");
        assert_eq!(schema_base("ünï@x"), "dbt_n");
    }
}
