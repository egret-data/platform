//! The reconciler (design `2027-01-01` §5): one pass over one instance whose `next_at` has
//! passed, under a lease. Everything outside Egret's own tables is behind [`Steps`].
//!
//! Before every step and every phase write the pass checks that the lease and the generation are
//! still the ones it claimed; if not, it writes nothing more. What a step failed with goes to the
//! server log only.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::Error;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use crate::probe::Lease;
use crate::store::{add_event_in, code_column, column, internal, reason_column, to_code};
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
    recheck_at: Option<DateTime<Utc>>,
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
    async fn migrate(&self, i: &Claimed, rerun: bool, lease: &dyn Lease)
        -> anyhow::Result<Verdict>;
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
        let token = Uuid::new_v4();
        let Some(i) = self.claim(token, only).await? else {
            return Ok(Pass::Idle);
        };
        let lease = Held {
            store: self.store.clone(),
            clock: self.clock.clone(),
            id: i.id,
            token,
            generation: i.generation,
        };
        let id = i.id;
        let ended = Run {
            r: self,
            lease: &lease,
            phase: i.phase,
            reason: i.reason,
            i,
        }
        .drive()
        .await;
        // The claim is given back also when the generation moved on, so that the request is
        // served at once. Another replica's claim does not match.
        sqlx::query(
            "UPDATE airflow.instances SET lease_token = NULL, lease_until = NULL \
             WHERE id = $1 AND lease_token = $2",
        )
        .bind(id)
        .bind(token)
        .execute(&self.store.db.pool)
        .await
        .map_err(internal)?;
        match ended {
            Ok(()) => Ok(Pass::Done(id)),
            Err(Stop::Lost) => Ok(Pass::Lost(id)),
            Err(Stop::Db(e)) => Err(e),
        }
    }

    async fn claim(&self, token: Uuid, only: Option<Uuid>) -> Result<Option<Claimed>, Error> {
        let row = sqlx::query(
            "UPDATE airflow.instances SET lease_token = $1, \
             lease_until = $2 + interval '60 seconds' WHERE id = (\
             SELECT id FROM airflow.instances WHERE phase <> 'deleted' AND next_at <= $2 \
             AND (lease_until IS NULL OR lease_until <= $2) \
             AND ($3::uuid IS NULL OR id = $3) \
             ORDER BY next_at LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING *",
        )
        .bind(token)
        .bind(self.clock.now())
        .bind(only)
        .fetch_optional(&self.store.db.pool)
        .await
        .map_err(internal)?;
        row.as_ref().map(claimed).transpose()
    }
}

fn claimed(row: &PgRow) -> Result<Claimed, Error> {
    Ok(Claimed {
        id: column(row, "id")?,
        name: column(row, "name")?,
        namespace: column(row, "namespace")?,
        workspace_id: column(row, "workspace_id")?,
        tier: code_column(row, "tier")?,
        max_task_pods: column(row, "max_task_pods")?,
        generation: column(row, "generation")?,
        desired: code_column(row, "desired")?,
        delete_data: column(row, "delete_data")?,
        cluster_already_removed: column(row, "cluster_already_removed")?,
        running_image: column(row, "running_image")?,
        phase: code_column(row, "phase")?,
        reason: reason_column(row)?,
        observed_generation: column(row, "observed_generation")?,
        tries: column(row, "tries")?,
        held: column(row, "held")?,
        halted: column(row, "halted")?,
        rerun_migration: column(row, "rerun_migration")?,
        namespace_gone: column(row, "namespace_gone")?,
        alerted: column(row, "alerted")?,
        not_checked_since: column(row, "not_checked_since")?,
        recheck_at: column(row, "recheck_at")?,
        unready_since: column(row, "unready_since")?,
    })
}

/// The claim of one pass.
struct Held {
    store: AirflowStore,
    clock: Arc<dyn Clock>,
    id: Uuid,
    token: Uuid,
    generation: i64,
}

impl Held {
    async fn extend(&self) -> Result<bool, Error> {
        let done = sqlx::query(
            "UPDATE airflow.instances SET lease_until = $4 + interval '60 seconds' \
             WHERE id = $1 AND lease_token = $2 AND generation = $3 AND lease_until > $4",
        )
        .bind(self.id)
        .bind(self.token)
        .bind(self.generation)
        .bind(self.clock.now())
        .execute(&self.store.db.pool)
        .await
        .map_err(internal)?;
        Ok(done.rows_affected() == 1)
    }
}

#[async_trait::async_trait]
impl Lease for Held {
    /// A database that does not answer counts as lost: nobody can tell.
    async fn renew(&self) -> bool {
        self.extend().await.unwrap_or_else(|e| {
            tracing::warn!(instance = %self.id, error = ?e, "airflow: lease not renewed");
            false
        })
    }
}

/// Why a pass ends early.
enum Stop {
    Lost,
    Db(Error),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Db(e)
    }
}

const RETRY_SECONDS: [i64; 4] = [10, 30, 120, 300];
const PENDING_SECONDS: i64 = 10;
const AGAIN_SECONDS: i64 = 60;
const RECHECK_SECONDS: i64 = 300;
/// For what only a request changes; a request sets `next_at` itself.
const PARKED_SECONDS: i64 = 86_400;
const DEGRADED_AFTER_SECONDS: i64 = 120;
const ALERT_AFTER_SECONDS: i64 = 86_400;

#[derive(Clone, Copy)]
enum Step {
    Namespace,
    Keys,
    Database,
    Config,
    Walls,
    Migrate,
    ApiServer,
    ApiChecks,
    Components,
    Health,
}

const PIPELINE: [(AirflowPhase, Step); 10] = {
    use AirflowPhase as P;
    [
        (P::Checking, Step::Namespace),
        (P::Installing, Step::Keys),
        (P::Installing, Step::Database),
        (P::Installing, Step::Config),
        (P::Installing, Step::Walls),
        (P::Migrating, Step::Migrate),
        (P::Starting, Step::ApiServer),
        (P::Starting, Step::ApiChecks),
        (P::Starting, Step::Components),
        (P::Starting, Step::Health),
    ]
};

/// What a pass leaves in the row besides phase and reason.
struct Kept {
    next_in: i64,
    tries: i32,
    observed: i64,
    held: bool,
    halted: bool,
    rerun_migration: bool,
    namespace_gone: bool,
    alerted: bool,
    not_checked_since: Option<DateTime<Utc>>,
    recheck_at: Option<DateTime<Utc>>,
    unready_since: Option<DateTime<Utc>>,
}

struct Run<'a> {
    r: &'a Reconciler,
    lease: &'a Held,
    i: Claimed,
    /// As last written by this pass.
    phase: AirflowPhase,
    reason: Option<AirflowReason>,
}

impl Run<'_> {
    fn kept(&self, next_in: i64) -> Kept {
        Kept {
            next_in,
            tries: 0,
            observed: self.i.observed_generation,
            held: self.i.held,
            halted: self.i.halted,
            rerun_migration: self.i.rerun_migration,
            namespace_gone: self.i.namespace_gone,
            alerted: self.i.alerted,
            not_checked_since: self.i.not_checked_since,
            recheck_at: self.i.recheck_at,
            unready_since: self.i.unready_since,
        }
    }

    async fn own(&self) -> Result<(), Stop> {
        if self.lease.extend().await? {
            Ok(())
        } else {
            Err(Stop::Lost)
        }
    }

    /// Runs a step under the lease, which is renewed meanwhile. A step whose lease is lost is
    /// dropped where it is.
    async fn call<T>(
        &self,
        step: impl Future<Output = anyhow::Result<T>>,
    ) -> Result<anyhow::Result<T>, Stop> {
        self.own().await?;
        tokio::pin!(step);
        loop {
            tokio::select! {
                done = &mut step => return Ok(done),
                () = tokio::time::sleep(self.r.renew_every) => self.own().await?,
            }
        }
    }

    /// One fenced write, with an event when phase or reason change.
    async fn write(
        &mut self,
        phase: AirflowPhase,
        reason: Option<AirflowReason>,
        k: &Kept,
    ) -> Result<(), Stop> {
        let now = self.r.clock.now();
        let pool = &self.r.store.db.pool;
        let mut tx = pool.begin().await.map_err(internal)?;
        let done = sqlx::query(
            "UPDATE airflow.instances SET phase = $4, reason = $5, \
             phase_since = CASE WHEN phase = $4 THEN phase_since ELSE $6 END, \
             next_at = $7, tries = $8, observed_generation = $9, held = $10, halted = $11, \
             rerun_migration = $12, namespace_gone = $13, alerted = $14, \
             not_checked_since = $15, unready_since = $16, recheck_at = $17 \
             WHERE id = $1 AND lease_token = $2 AND generation = $3 AND lease_until > $6",
        )
        .bind(self.i.id)
        .bind(self.lease.token)
        .bind(self.i.generation)
        .bind(to_code(phase)?)
        .bind(reason.map(to_code).transpose()?)
        .bind(now)
        .bind(now + chrono::Duration::seconds(k.next_in))
        .bind(k.tries)
        .bind(k.observed)
        .bind(k.held)
        .bind(k.halted)
        .bind(k.rerun_migration)
        .bind(k.namespace_gone)
        .bind(k.alerted)
        .bind(k.not_checked_since)
        .bind(k.unready_since)
        .bind(k.recheck_at)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        if done.rows_affected() != 1 {
            return Err(Stop::Lost);
        }
        if (phase, reason) != (self.phase, self.reason) {
            add_event_in(&mut tx, self.i.id, phase, reason).await?;
        }
        tx.commit().await.map_err(internal)?;
        (self.phase, self.reason) = (phase, reason);
        Ok(())
    }

    /// Leaves phase and reason as they are.
    async fn keep(&mut self, k: Kept) -> Result<(), Stop> {
        self.write(self.phase, self.reason, &k).await
    }

    async fn retry(&mut self, error: anyhow::Error) -> Result<(), Stop> {
        tracing::warn!(instance = %self.i.id, error = ?error, "airflow: step failed");
        let tries = self.i.tries.saturating_add(1);
        let at = usize::try_from(tries - 1).unwrap_or(0);
        let mut k = self.kept(RETRY_SECONDS[at.min(RETRY_SECONDS.len() - 1)]);
        k.tries = tries;
        self.keep(k).await
    }

    async fn drive(self) -> Result<(), Stop> {
        match self.i.desired {
            AirflowDesired::Deleted => self.delete().await,
            AirflowDesired::Stopped => self.stop().await,
            AirflowDesired::Running if self.i.held => self.hold().await,
            AirflowDesired::Running => self.start().await,
        }
    }

    async fn stop(mut self) -> Result<(), Stop> {
        use AirflowPhase as P;
        if self.phase != P::Stopped {
            let k = self.kept(PENDING_SECONDS);
            self.write(P::Stopping, None, &k).await?;
            let steps = self.r.steps.clone();
            match self.call(steps.stop(&self.i, self.lease)).await? {
                Ok(Verdict::Done) => {}
                Ok(_) => return Ok(()),
                Err(e) => return self.retry(e).await,
            }
        }
        let mut k = self.kept(PARKED_SECONDS);
        k.observed = self.i.generation;
        (k.held, k.halted, k.alerted) = (false, false, false);
        (k.not_checked_since, k.recheck_at, k.unready_since) = (None, None, None);
        self.write(P::Stopped, None, &k).await
    }

    async fn delete(mut self) -> Result<(), Stop> {
        use AirflowPhase as P;
        // While a person's confirmation is awaited, the instance stays `blocked`.
        let waits =
            self.phase == P::Blocked && self.i.namespace_gone && !self.i.cluster_already_removed;
        if !waits {
            let k = self.kept(PENDING_SECONDS);
            self.write(P::Deleting, None, &k).await?;
        }
        let steps = self.r.steps.clone();
        match self.call(steps.delete(&self.i, self.lease)).await? {
            Ok(Removal::Done) => {
                let mut k = self.kept(PARKED_SECONDS);
                k.observed = self.i.generation;
                self.write(P::Deleted, None, &k).await
            }
            Ok(Removal::Pending) => {
                let k = self.kept(PENDING_SECONDS);
                self.write(P::Deleting, None, &k).await
            }
            Ok(Removal::NamespaceGone) => {
                let mut k = self.kept(RECHECK_SECONDS);
                k.namespace_gone = true;
                self.write(P::Blocked, Some(AirflowReason::Namespace), &k)
                    .await
            }
            Err(e) => self.retry(e).await,
        }
    }

    /// Waits for a person. What was halted is kept down, and the administrators are told once.
    async fn hold(mut self) -> Result<(), Stop> {
        let mut k = self.kept(RECHECK_SECONDS);
        if self.i.halted {
            let steps = self.r.steps.clone();
            if let Err(e) = self.call(steps.halt(&self.i, self.lease)).await? {
                return self.retry(e).await;
            }
            if !self.i.alerted {
                if let Some(reason) = self.reason {
                    let alert = Alert::Halted(reason);
                    match self.call(steps.alert(&self.i, alert)).await? {
                        Ok(()) => k.alerted = true,
                        Err(e) => return self.retry(e).await,
                    }
                }
            }
        }
        self.keep(k).await
    }

    /// A check or the migration failed. `stops`: the instance runs, or was halted before.
    async fn block(mut self, reason: AirflowReason, stops: bool) -> Result<(), Stop> {
        let held = stops || reason == AirflowReason::Migration;
        // Recorded first, so that a replica that takes over does not start it again.
        let mut k = self.kept(if held { 0 } else { RECHECK_SECONDS });
        k.held = held;
        k.halted = stops;
        k.alerted = false;
        k.rerun_migration = false;
        (k.not_checked_since, k.recheck_at, k.unready_since) = (None, None, None);
        self.write(AirflowPhase::Blocked, Some(reason), &k).await?;
        if !held {
            return Ok(());
        }
        (self.i.held, self.i.halted, self.i.alerted) = (true, stops, false);
        (self.i.rerun_migration, self.i.tries) = (false, 0);
        (self.i.not_checked_since, self.i.recheck_at) = (None, None);
        self.i.unready_since = None;
        self.hold().await
    }

    /// Since when a check could not run, and the alert after 24 hours.
    async fn not_checked(&mut self) -> Result<(), Stop> {
        let now = self.r.clock.now();
        let since = *self.i.not_checked_since.get_or_insert(now);
        if !self.i.alerted && (now - since).num_seconds() >= ALERT_AFTER_SECONDS {
            let steps = self.r.steps.clone();
            match self.call(steps.alert(&self.i, Alert::NotChecked)).await? {
                Ok(()) => self.i.alerted = true,
                Err(e) => tracing::warn!(instance = %self.i.id, error = ?e, "airflow: no alert"),
            }
        }
        Ok(())
    }

    async fn start(mut self) -> Result<(), Stop> {
        use AirflowPhase as P;
        // A running instance keeps its phase while it is looked at or changed.
        let live = matches!(self.phase, P::Running | P::Degraded);
        let stops = live || self.i.halted;
        // Between two tries of a check that could not run, it is only watched.
        let recheck = self.i.recheck_at.is_some_and(|at| at <= self.r.clock.now());
        let watch = live && self.i.observed_generation == self.i.generation && !recheck;
        let pipeline: &[(AirflowPhase, Step)] = if watch {
            &PIPELINE[PIPELINE.len() - 1..]
        } else {
            &PIPELINE
        };
        let mut unchecked = false;
        // Health is looked at in every pass, the other steps are not.
        let mut again = false;
        let mut unready = false;
        let steps = self.r.steps.clone();
        for &(phase, step) in pipeline {
            if !live && phase != self.phase {
                let k = self.kept(PENDING_SECONDS);
                self.write(phase, None, &k).await?;
            }
            let (i, lease) = (&self.i, self.lease);
            let ran = self
                .call(async {
                    match step {
                        Step::Namespace => steps.namespace(i, lease).await,
                        Step::Keys => steps.keys(i, lease).await,
                        Step::Database => steps.database(i, lease).await,
                        Step::Config => steps.config(i, lease).await,
                        Step::Walls => steps.walls(i, lease).await,
                        Step::Migrate => steps.migrate(i, i.rerun_migration, lease).await,
                        Step::ApiServer => steps.api_server(i, lease).await,
                        Step::ApiChecks => steps.api_checks(i, lease).await,
                        Step::Components => steps.components(i, lease).await,
                        Step::Health => steps.health(i, lease).await,
                    }
                })
                .await?;
            let verdict = match ran {
                Ok(v) => v,
                Err(e) => return self.retry(e).await,
            };
            // The second run was asked for once.
            if matches!(step, Step::Migrate) {
                self.i.rerun_migration = false;
            }
            match verdict {
                Verdict::Done => {}
                Verdict::Failed(reason) => return self.block(reason, stops).await,
                Verdict::NotChecked => {
                    self.not_checked().await?;
                    unchecked = true;
                    again |= !matches!(step, Step::Health);
                    // It stops nothing that runs, and nothing starts without it.
                    if !live {
                        let k = self.kept(RECHECK_SECONDS);
                        return self.keep(k).await;
                    }
                }
                Verdict::Pending if live && matches!(step, Step::Health) => unready = true,
                Verdict::Pending => {
                    let k = self.kept(PENDING_SECONDS);
                    return self.keep(k).await;
                }
            }
        }
        let now = self.r.clock.now();
        let mut k = self.kept(AGAIN_SECONDS);
        k.observed = self.i.generation;
        k.halted = false;
        if !watch {
            k.recheck_at = again.then(|| now + chrono::Duration::seconds(RECHECK_SECONDS));
        }
        if !unchecked && k.recheck_at.is_none() {
            (k.not_checked_since, k.alerted) = (None, false);
        }
        k.unready_since = unready.then(|| self.i.unready_since.unwrap_or(now));
        let degraded = k
            .unready_since
            .is_some_and(|since| (now - since).num_seconds() >= DEGRADED_AFTER_SECONDS);
        // Degraded ends only when every component is ready again.
        let phase = if degraded || (unready && self.phase == P::Degraded) {
            P::Degraded
        } else {
            P::Running
        };
        self.write(phase, None, &k).await
    }
}
