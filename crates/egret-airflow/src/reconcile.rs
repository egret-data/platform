//! The reconciler (design `2027-01-01` §5): one pass over one instance whose `next_at` has
//! passed, under a lease. Everything outside Egret's own tables is behind [`Steps`].
//!
//! Before every step and every phase write the pass checks that the lease and the generation are
//! still the ones it claimed; if not, it writes nothing more. What a step failed with goes to the
//! server log only.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::Error;
use uuid::Uuid;

use crate::probe::Lease;
use crate::{AirflowDesired, AirflowPhase, AirflowReason, AirflowStore, AirflowTier};

/// What a pass knows about the instance it claimed.
#[derive(Debug, Clone)]
pub struct Claimed {
    pub id: Uuid,
    pub name: String,
    pub namespace: String,
    pub workspace_id: Option<Uuid>,
    pub tier: AirflowTier,
    pub max_task_pods: i32,
    pub generation: i64,
    pub desired: AirflowDesired,
    pub delete_data: bool,
    pub cluster_already_removed: bool,
    pub running_image: Option<String>,
    phase: AirflowPhase,
    reason: Option<AirflowReason>,
    observed_generation: i64,
    tries: i32,
    held: bool,
    halted: bool,
    rerun_migration: bool,
    namespace_gone: bool,
    alerted: bool,
    not_checked_since: Option<DateTime<Utc>>,
    unready_since: Option<DateTime<Utc>>,
}

/// How a step ended. An `Err` instead is tried again on the retry times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Done,
    /// Under way, for example a job that runs or pods that are not ready yet.
    Pending,
    /// A check or the migration failed.
    Failed(AirflowReason),
    /// A check could not run: no capacity, cluster or database unreachable, no control.
    NotChecked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    Done,
    Pending,
    /// The namespace, or Egret's role in it, is gone and nobody has confirmed the removal.
    NamespaceGone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alert {
    /// A running instance was stopped by a failed check.
    Halted(AirflowReason),
    /// A check could not run for 24 hours.
    NotChecked,
}

/// Every contact of the reconciler with the outside. Each method can be run again, looks at what
/// is there first, and renews `lease` while it waits, giving up when that answers `false`.
#[async_trait::async_trait]
pub trait Steps: Send + Sync {
    /// The namespace and the admission rule for task pods are as needed (checks I1 and I7).
    async fn namespace(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// The instance has its keys in the secret store; missing ones are made.
    async fn keys(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// The database and its role exist (under an advisory lock) and pass check I3.
    async fn database(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// The config maps and secrets in the namespace hold what is wanted.
    async fn config(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// The network, database reachability and log store checks.
    async fn walls(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// The migration job of the wanted image has succeeded. A failed job is left as it is and
    /// answered `Failed`, unless `rerun`: then it is deleted and run once more.
    async fn migrate(
        &self,
        i: &Claimed,
        rerun: bool,
        lease: &dyn Lease,
    ) -> anyhow::Result<Verdict>;
    /// The API server is applied and ready.
    async fn api_server(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// The checks of the running API server (I6).
    async fn api_checks(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// Scheduler, DAG processor and triggerer are applied.
    async fn components(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// Readiness of all components, `/api/v2/monitor/health`, drift of Egret's objects and the
    /// checks that are repeated. `Pending`: a component is not ready.
    async fn health(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// Scheduler, DAG processor and triggerer to zero. Deletes nothing; the API server stays.
    async fn halt(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<()>;
    /// The scheduler to zero, 10 minutes for task pods (answered `Pending` meanwhile), then the
    /// other components, then every pod and job of the namespace until none is left. Database,
    /// keys and logs stay.
    async fn stop(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Verdict>;
    /// As stop, then Egret's objects, until the namespace holds no pod, job, Secret or config map
    /// of the instance. Database, role and logs only with `delete_data`; otherwise the role
    /// loses its login and the keys but the Fernet key are deleted. Needs no check to pass.
    async fn delete(&self, i: &Claimed, lease: &dyn Lease) -> anyhow::Result<Removal>;
    /// Tells the platform administrators.
    async fn alert(&self, i: &Claimed, alert: Alert) -> anyhow::Result<()>;
}

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// What one call of [`Reconciler::pass`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// Nothing is due.
    Idle,
    Done(Uuid),
    /// The lease or the generation is another one's now.
    Lost(Uuid),
}

#[derive(Clone)]
pub struct Reconciler {
    store: AirflowStore,
    steps: Arc<dyn Steps>,
    clock: Arc<dyn Clock>,
    renew_every: Duration,
}

impl Reconciler {
    pub fn new(store: AirflowStore, steps: Arc<dyn Steps>, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            steps,
            clock,
            renew_every: Duration::from_secs(20),
        }
    }

    /// How often the lease is renewed while a step runs; less than the 60 s it lasts.
    pub fn renew_every(mut self, every: Duration) -> Self {
        self.renew_every = every;
        self
    }

    /// Claims one due instance, or `only` that one if it is due, and takes it as far as it goes.
    pub async fn pass(&self, only: Option<Uuid>) -> Result<Pass, Error> {
        todo!("{only:?}")
    }
}
