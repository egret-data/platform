//! The git grant of a job run (#1034): what egret registers with the job pod's `gate` container so
//! the checkout can clone the project's repository, private or not.
//!
//! Same rules as a session (`proxy::remote_spec`): the host is vetted against the egress policy and
//! pinned to the address that was vetted, and a project with a git secret (#1018) gets the
//! workspace credential. The result goes to the gate over the exec's stdin; it is never in the pod
//! spec, a label or an argv, and the container that runs dbt gets only the opaque handle.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::git::{self, GitCredential};
use crate::projects;
use crate::run_store::RunPlanRow;
use crate::store::ProjectRepo;

/// Where a job executor gets the grant body for a run (`{url, credential, default_branch, pin}`).
#[async_trait]
pub trait GitGrants: Send + Sync {
    /// An error is a short, secret-free sentence fit for the run's log.
    async fn grant(&self, run: &RunPlanRow) -> Result<Value, String>;
}

pub struct RepoGrants {
    pub projects: ProjectRepo,
    pub secrets: egret_secrets::WorkspaceSecretStore,
    pub egress_policy: egret_egress::SsrfPolicy,
    pub resolver: Arc<dyn egret_egress::Resolver>,
}

#[async_trait]
impl GitGrants for RepoGrants {
    async fn grant(&self, run: &RunPlanRow) -> Result<Value, String> {
        // Only the schemes a pod may clone; `file:`, `ext::` and the rest never reach git.
        let pin = match git::vet_remote(&run.repo_url, &self.egress_policy, &*self.resolver).await {
            Ok(p) => p,
            Err(git::VetError::Blocked) => {
                return Err("the repository host is not allowed".into());
            }
            Err(git::VetError::Unresolvable) => {
                return Err("the repository host does not resolve".into());
            }
        };
        if pin.host.ssh {
            return Err("ssh repositories are not supported for job runs, use https".into());
        }
        let project = self
            .projects
            .get(run.workspace_id, run.project_id)
            .await
            .map_err(|_| "the project cannot be read".to_string())?;
        let credential = match project.git_secret_id {
            None => Value::Null,
            Some(sid) => {
                match projects::credential_from(&self.secrets, run.workspace_id, sid).await? {
                    Some(GitCredential::Basic { username, password }) => {
                        json!({"kind": "basic", "username": username, "password": password})
                    }
                    // Cloned over https only in a job pod: an ssh key has nowhere to go.
                    Some(GitCredential::SshKey(_)) => {
                        return Err("ssh credentials are not supported for job runs".into())
                    }
                    None => Value::Null,
                }
            }
        };
        Ok(json!({
            "url": run.repo_url,
            "credential": credential,
            "default_branch": run.default_branch,
            "pin": {"ip": pin.ip.to_string(), "host": pin.host.host, "port": pin.host.port,
                    "ssh": pin.host.ssh},
        }))
    }
}
