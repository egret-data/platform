//! The per-profile OPA snapshot cache and its refresher (governance SP2b,
//! D3). The decision path reads [`SnapshotCache::get`] and
//! [`SnapshotCache::binding`] only; it never touches the database. The
//! refresher ([`spawn_snapshot_refresher`]) runs [`SnapshotCache::refresh_once`]
//! each period and rebuilds a profile only when its `(policy_version,
//! tag_version)` moved.
//!
//! **Every build** runs in one `REPEATABLE READ, READ ONLY` transaction with
//! the key read inside it, and:
//!
//! 1. **re-checks the stored state** (C8): a profile holding a row the
//!    evaluator would ignore (`egret_policy::opa_guard`) or a stored pair of
//!    mask/row-filter policies whose winner the IR does not express, in a
//!    unit the profile's download serves
//!    ([`crate::overlap::stored_overlaps_of_via`], which reads only the
//!    profile's own units and its tag service's) is **not built**, and every
//!    request on it is denied. No previous snapshot is kept: the stored state
//!    is the problem, not the build.
//! 2. builds data ++ infrastructure into a fresh snapshot;
//! 3. **on a data-lowering failure** (C4), including a `Snapshot::build`
//!    refusal, splices freshly lowered infrastructure into the previous
//!    snapshot, so the SP2a kill switch still takes effect: a disabled admin
//!    loses all-access within one refresh even while the profile's data
//!    lowering is broken. With no previous snapshot, or when the
//!    infrastructure cannot be lowered either, the profile is not built.
//!
//! **The key is remembered** whatever a deterministic outcome was (built,
//! spliced, refused, not built), so the same failure is not retried, nor
//! recorded again, every period.
//!
//! **A failure to read the state is not an outcome** ("unread"): an error
//! beginning the transaction, reading the key or running the stored-state
//! queries, or a database error (`CompileError::Db`/`LockTimeout`) from
//! either lowering. A database error aborts the Postgres transaction, so
//! nothing read after it means anything. The entry's key becomes `None`, so
//! the next period retries, and a single unread records nothing in
//! `compile_runs`. Whether the held snapshot survives depends on what the
//! build learnt before the error:
//!
//! - **The key was read and differs from the key the held snapshot was
//!   verified at** (a later step failed: the stored-state queries or either
//!   lowering): the snapshot is **dropped** and the profile denies. The state
//!   it was verified against has changed (an operator row may have been
//!   added, an admin disabled); serving it while the error lasts, which for a
//!   deterministic sqlx error is forever, would answer from state the store
//!   no longer holds.
//! - **The key could not be read** (begin, `SET TRANSACTION` or the key read
//!   failed), or it equals the verified key: the snapshot is **kept**. While
//!   the database cannot be read, no commit can land either, so the state
//!   the snapshot was verified at is the latest committed state this
//!   refresher could have seen.
//! - **Bound:** at [`MAX_UNREAD`] consecutive unread outcomes (any other
//!   outcome resets the count) any held snapshot is dropped and one failure
//!   is recorded, `"OPA snapshot: state unreadable for {n} refreshes:
//!   {err}"`. Nothing more is recorded until the count resets.
//!
//! **Which key is authoritative.** The entry's key is the key the last build
//! READ; the refresher compares against it. [`Snapshot::key`] is the key the
//! snapshot's DATA was read at: after a splice it is older than the entry's
//! key, because the data is the previous build's and only the
//! infrastructure is fresh. A caller that reports "the version this decision
//! was made at" should report the snapshot's key (the data's), and take the
//! entry's freshness from the refresher, not from the snapshot.
//!
//! **One refresh at a time.** [`SnapshotCache::refresh_once`] holds an async
//! mutex for its whole run, so two callers (the refresher and a warm-up) can
//! neither overwrite a newer build with an older one nor re-insert an entry
//! the other just dropped.
//!
//! **A process that has not reported for too long answers nothing.** A rename
//! waits for the processes whose report still counts
//! (`egret_policy::opa_replicas`), so a refresher that is stuck or failing
//! would be renamed past while it still holds the old rules. Once the last
//! report is [`ANSWERS_FOR`] old, by a monotonic clock, the surface refuses
//! every request ([`SnapshotCache::unreported_for`]). It answers again after a
//! new report AND a refresh made after that report: a rename that did not see
//! the row committed before that refresh, and a later one waits for the row.
//! A snapshot that refresh could not bring to the current versions is dropped.
//! For the same reason a profile is reported, with no rules, before it is
//! first built.
//!
//! **Which profiles** (open question (a)): those with `mechanism = 'opa'`, and
//! those with a bound engine whose `applied_mechanism = 'opa'`. A switch back
//! to Ranger is not atomic across engines; an engine not yet re-applied still
//! runs the OPA plugin and keeps being answered until it is.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use egret_perm::CompileError;
use egret_perm_eval::{Snapshot, SnapshotInput};
use egret_perm_ir::statement::Statement;
use egret_policy::opa_replicas::{COUNTS_FOR, REPORT_EVERY};
use sqlx::PgPool;

use super::build::{
    lineage_reads_via, lower_infra_via, snapshot_parts_via, MissingUsername, SnapshotParts,
};

/// What the decision path finds for one profile.
pub enum Lookup {
    /// Not served over OPA (no entry).
    NotOpa,
    /// Served over OPA, but no snapshot is held: deny everything.
    NotBuilt {
        error: Option<String>,
    },
    Ready(Arc<Snapshot>),
}

impl std::fmt::Debug for Lookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOpa => f.write_str("NotOpa"),
            Self::NotBuilt { error } => f.debug_struct("NotBuilt").field("error", error).finish(),
            Self::Ready(s) => f
                .debug_struct("Ready")
                .field("service_id", &s.service_id())
                .field("key", &s.key())
                .finish(),
        }
    }
}

/// Consecutive unread refreshes after which a profile's held snapshot is
/// dropped and one failure is recorded (about 30 s at the 1 s period).
pub const MAX_UNREAD: u32 = 30;

/// How often the refresher runs [`SnapshotCache::refresh_once`] in
/// production. [`MAX_UNREAD`] assumes it.
pub const REFRESH_PERIOD: std::time::Duration = std::time::Duration::from_secs(1);

/// How old a process's last report may be for it still to answer: a report
/// counts for [`COUNTS_FOR`], and a process stops one [`REPORT_EVERY`] before
/// a rename would stop waiting for it.
pub const ANSWERS_FOR: Duration = COUNTS_FOR.saturating_sub(REPORT_EVERY);

struct CacheEntry {
    /// The key the last build read (authoritative for the refresh); None:
    /// the state could not be read, so the next refresh retries.
    key: Option<(i64, i64)>,
    /// The key the last deterministic outcome was decided at: what the held
    /// snapshot, if any, was verified against. An unread leaves it as it was.
    verified: Option<(i64, i64)>,
    snapshot: Option<Arc<Snapshot>>,
    error: Option<String>,
    /// The refusal class of a not-built outcome ([`Outcome::Failed`]'s
    /// `class`); None for every other outcome.
    class: Option<&'static str>,
    /// Consecutive unread outcomes; any other outcome resets it.
    unread: u32,
}

#[derive(Default)]
struct State {
    entries: HashMap<i64, CacheEntry>,
    bindings: HashMap<uuid::Uuid, i64>,
}

pub struct SnapshotCache {
    state: RwLock<State>,
    /// Held across [`Self::refresh_once`]: one refresh at a time.
    refreshing: tokio::sync::Mutex<()>,
    report_every: Duration,
    answers_for: Duration,
    /// When the last report that lets this process answer was made; None:
    /// none yet, and then no profile is held either.
    reported_at: RwLock<Option<Instant>>,
    /// Whether the current lapse has been logged.
    lapse_logged: AtomicBool,
}

impl Default for SnapshotCache {
    fn default() -> Self {
        Self {
            state: RwLock::default(),
            refreshing: tokio::sync::Mutex::default(),
            report_every: REPORT_EVERY,
            answers_for: ANSWERS_FOR,
            reported_at: RwLock::default(),
            lapse_logged: AtomicBool::new(false),
        }
    }
}

/// What one [`SnapshotCache::refresh_once`] did, by profile id.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RefreshReport {
    /// A fresh snapshot at the profile's current key.
    pub rebuilt: Vec<i64>,
    /// The data lowering failed: the previous data with fresh infrastructure.
    pub spliced: Vec<i64>,
    /// Not built: every request on the profile is denied.
    pub failed: Vec<i64>,
    /// No longer served over OPA: the entry is gone.
    pub dropped: Vec<i64>,
    /// The state could not be read: retried next period, a previous snapshot
    /// kept (none: not built).
    pub unread: Vec<i64>,
}

/// How one build ended, before it is stored.
pub(crate) enum Outcome {
    Rebuilt(Snapshot),
    Spliced {
        snapshot: Snapshot,
        error: String,
    },
    Failed {
        error: String,
        /// What kind of refusal, naming nothing the error carries: a
        /// [`CompileError`] variant, `StoredStateRefused`, `SnapshotRefused`,
        /// `NotATrinoProfile`, `InfraNotLowered` or `InfraNotSpliced`. Explain
        /// answers with this, never with `error`.
        class: &'static str,
    },
    /// `read`: the key the build read before it failed; None: unknown. The
    /// held snapshot is kept only when `read` is unknown or equals the key
    /// that snapshot was verified at.
    Unread {
        cause: String,
        read: Option<(i64, i64)>,
    },
}

pub(crate) struct Built {
    /// None: the state could not be read (retry next period).
    pub(crate) key: Option<(i64, i64)>,
    pub(crate) outcome: Outcome,
    /// The message `record_compile_failure` records, without its prefix.
    pub(crate) record: Option<String>,
}

impl SnapshotCache {
    /// A cache whose refresher renews its report every `every` and whose
    /// process stops answering once that report is `answers_for` old.
    pub fn with_report_times(every: Duration, answers_for: Duration) -> Self {
        Self {
            report_every: every,
            answers_for,
            ..Self::default()
        }
    }

    /// How long ago this process last reported, when that is too long for it
    /// to answer ([`ANSWERS_FOR`]); None: it may answer.
    pub fn unreported_for(&self) -> Option<Duration> {
        let at = (*self.reported_at.read().unwrap_or_else(|p| p.into_inner()))?;
        let age = at.elapsed();
        if age < self.answers_for {
            return None;
        }
        if !self.lapse_logged.swap(true, Ordering::Relaxed) {
            tracing::error!(
                seconds = age.as_secs(),
                "OPA requests are denied: this process has not reported which rules it answers \
                 from for too long (its refresh or its report is failing or stuck), and a rename \
                 may no longer wait for it"
            );
        }
        Some(age)
    }

    /// A report made at `at` reached the store.
    fn reported(&self, at: Instant) {
        *self.reported_at.write().unwrap_or_else(|p| p.into_inner()) = Some(at);
        if at.elapsed() < self.answers_for && self.lapse_logged.swap(false, Ordering::Relaxed) {
            tracing::info!("OPA requests are answered again: this process has reported its rules");
        }
    }

    /// After a lapse: the report made at `at` was followed by a refresh. A
    /// held snapshot that is not at its entry's versions (the refresh could not
    /// read it, or could not build its data and kept the previous one) may
    /// predate a change that did not wait for this process, so it is dropped.
    fn answers_again(&self, at: Instant) {
        {
            let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
            for e in state.entries.values_mut() {
                if e.snapshot.as_ref().is_some_and(|s| Some(s.key()) != e.key) {
                    e.snapshot = None;
                }
            }
        }
        self.reported(at);
    }

    pub fn get(&self, service_id: i64) -> Lookup {
        let state = self.state.read().unwrap_or_else(|p| p.into_inner());
        match state.entries.get(&service_id) {
            None => Lookup::NotOpa,
            Some(CacheEntry {
                snapshot: Some(s), ..
            }) => Lookup::Ready(Arc::clone(s)),
            Some(e) => Lookup::NotBuilt {
                error: e.error.clone(),
            },
        }
    }

    /// The key `service_id`'s entry was last decided at (the key its last
    /// build read), and the refusal class when that decision was "not
    /// built"; None: no entry, or its state could not be read. Explain reads
    /// it to tell a `NotBuilt` at the profile's current key (the refresher
    /// refused that state) from one it has not rebuilt yet, and a `Ready`
    /// spliced at the current key from a stale one.
    pub fn decided_at(&self, service_id: i64) -> Option<((i64, i64), Option<&'static str>)> {
        let state = self.state.read().unwrap_or_else(|p| p.into_inner());
        state
            .entries
            .get(&service_id)
            .and_then(|e| e.key.map(|k| (k, e.class)))
    }

    /// Every served profile and the versions its held snapshot's DATA was read
    /// at ([`Snapshot::key`]: older than the entry's key after a splice); `None`
    /// when no snapshot is held. What this process answers from, by profile.
    pub fn held(&self) -> Vec<(i64, Option<(i64, i64)>)> {
        let state = self.state.read().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<_> = state
            .entries
            .iter()
            .map(|(id, e)| (*id, e.snapshot.as_ref().map(|s| s.key())))
            .collect();
        out.sort_unstable();
        out
    }

    /// The profile an engine is bound to, as of the last refresh; None: unknown or bound to no served profile.
    pub fn binding(&self, engine_id: uuid::Uuid) -> Option<i64> {
        let state = self.state.read().unwrap_or_else(|p| p.into_inner());
        state.bindings.get(&engine_id).copied()
    }

    /// Test seam: hold `snapshot` as `service_id`'s Ready entry.
    #[doc(hidden)]
    pub fn insert_for_test(&self, service_id: i64, snapshot: Snapshot) {
        let key = Some(snapshot.key());
        let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
        state.entries.insert(
            service_id,
            CacheEntry {
                key,
                verified: key,
                snapshot: Some(Arc::new(snapshot)),
                error: None,
                class: None,
                unread: 0,
            },
        );
    }

    /// Test seam: `service_id` is served over OPA but holds no snapshot.
    #[doc(hidden)]
    pub fn insert_not_built_for_test(&self, service_id: i64, error: Option<String>) {
        let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
        state.entries.insert(
            service_id,
            CacheEntry {
                key: None,
                verified: None,
                snapshot: None,
                error,
                class: None,
                unread: 0,
            },
        );
    }

    /// Test seam: bind `engine` to `service_id` (None: unbind).
    #[doc(hidden)]
    pub fn bind_for_test(&self, engine: uuid::Uuid, service_id: Option<i64>) {
        let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
        match service_id {
            Some(id) => state.bindings.insert(engine, id),
            None => state.bindings.remove(&engine),
        };
    }

    pub async fn refresh_once(&self, pool: &PgPool) -> Result<RefreshReport, sqlx::Error> {
        self.refresh(pool, None).await
    }

    /// [`Self::refresh_once`], for the process `replica` when it reports what
    /// it answers from: a profile it does not hold yet is reported, with no
    /// rules, before it is built, and left for the next period if that fails.
    async fn refresh(
        &self,
        pool: &PgPool,
        replica: Option<uuid::Uuid>,
    ) -> Result<RefreshReport, sqlx::Error> {
        let _one_at_a_time = self.refreshing.lock().await;
        let listed: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT s.id, s.policy_version, s.tag_version FROM policy.authz_services s \
              WHERE s.mechanism = 'opa' \
                 OR EXISTS (SELECT 1 FROM engine_mgmt.engines e \
                             WHERE e.authz_service_id = s.id AND e.applied_mechanism = 'opa') \
              ORDER BY s.id",
        )
        .fetch_all(pool)
        .await?;
        let ids: Vec<i64> = listed.iter().map(|(id, _, _)| *id).collect();
        // I3: the surface never trusts a cached binding; the map is replaced
        // from the engine rows on every refresh.
        let bindings: Vec<(uuid::Uuid, i64)> = sqlx::query_as(
            "SELECT id, authz_service_id FROM engine_mgmt.engines \
              WHERE authz_service_id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(pool)
        .await?;

        let mut report = RefreshReport::default();
        {
            let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
            state.bindings = bindings.into_iter().collect();
            let keep: HashSet<i64> = ids.iter().copied().collect();
            report.dropped = state
                .entries
                .keys()
                .copied()
                .filter(|id| !keep.contains(id))
                .collect();
            report.dropped.sort_unstable();
            for id in &report.dropped {
                state.entries.remove(id);
            }
        }

        let unreported = match replica {
            Some(replica) => self.report_new_profiles(pool, replica, &ids).await,
            None => HashSet::new(),
        };
        for &(id, policy_version, tag_version) in &listed {
            if unreported.contains(&id) {
                continue;
            }
            let (cached, previous) = {
                let state = self.state.read().unwrap_or_else(|p| p.into_inner());
                match state.entries.get(&id) {
                    Some(e) => (e.key, e.snapshot.clone()),
                    None => (None, None),
                }
            };
            if cached == Some((policy_version, tag_version)) {
                continue;
            }
            let built = build_entry(pool, id, previous).await;
            if let Some(msg) = &built.record {
                if let Err(e) = crate::compile_runs::record_compile_failure(
                    pool,
                    id,
                    &format!("OPA snapshot: {msg}"),
                )
                .await
                {
                    tracing::warn!(service_id = id, error = %e, "could not record the OPA snapshot failure");
                }
            }
            if let Some(msg) = self.apply(id, built, &mut report) {
                if let Err(e) = crate::compile_runs::record_compile_failure(
                    pool,
                    id,
                    &format!("OPA snapshot: {msg}"),
                )
                .await
                {
                    tracing::warn!(service_id = id, error = %e, "could not record the OPA snapshot failure");
                }
            }
            if let Some(replica) = replica {
                self.renew_report(pool, replica, &ids).await;
            }
        }
        Ok(report)
    }

    /// Between two builds: a refresh of many profiles can outlast a report,
    /// so renew one that is [`REPORT_EVERY`] old with what is held now. Never
    /// after a lapse, which only a whole refresh made after a report ends.
    async fn renew_report(&self, pool: &PgPool, replica: uuid::Uuid, ids: &[i64]) {
        let due = self
            .reported_at
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .is_some_and(|at| at.elapsed() >= self.report_every);
        if !due || self.unreported_for().is_some() {
            return;
        }
        let mut held = self.held();
        {
            let state = self.state.read().unwrap_or_else(|p| p.into_inner());
            held.extend(
                ids.iter()
                    .filter(|id| !state.entries.contains_key(id))
                    .map(|id| (*id, None)),
            );
        }
        let at = Instant::now();
        match egret_policy::report_opa_replica(pool, replica, &held, COUNTS_FOR).await {
            // A lapse that began while this was being written stands.
            Ok(()) if self.unreported_for().is_none() => self.reported(at),
            Ok(()) => {}
            Err(e) => {
                tracing::warn!(error = %e, "could not renew the report during a refresh");
            }
        }
    }

    /// Report the profiles of `ids` held by no entry, with no rules (and every
    /// other with what is held). Returns those left unreported.
    async fn report_new_profiles(
        &self,
        pool: &PgPool,
        replica: uuid::Uuid,
        ids: &[i64],
    ) -> HashSet<i64> {
        let mut held = self.held();
        let new: HashSet<i64> = {
            let state = self.state.read().unwrap_or_else(|p| p.into_inner());
            ids.iter()
                .copied()
                .filter(|id| !state.entries.contains_key(id))
                .collect()
        };
        if new.is_empty() {
            return new;
        }
        held.extend(new.iter().map(|id| (*id, None)));
        let at = Instant::now();
        match egret_policy::report_opa_replica(pool, replica, &held, COUNTS_FOR).await {
            Ok(()) => {
                // The first row starts the clock: a refresh that hangs after
                // it must not leave what it has built answering for ever. A
                // later one does not move it: it says nothing of the others.
                self.reported_at
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .get_or_insert(at);
                HashSet::new()
            }
            Err(e) => {
                tracing::warn!(error = %e,
                    "could not report a profile before serving it; retrying");
                new
            }
        }
    }

    /// Store one build's outcome as `id`'s entry.
    /// Store one build's outcome as `id`'s entry. Some: a failure to record
    /// (the unread bound was reached), without its `OPA snapshot: ` prefix.
    fn apply(&self, id: i64, built: Built, report: &mut RefreshReport) -> Option<String> {
        let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
        let decided = |snapshot: Option<Snapshot>,
                       error: Option<String>,
                       class: Option<&'static str>| CacheEntry {
            key: built.key,
            verified: built.key,
            snapshot: snapshot.map(Arc::new),
            error,
            class,
            unread: 0,
        };
        let mut record = None;
        let entry = match built.outcome {
            Outcome::Rebuilt(s) => {
                report.rebuilt.push(id);
                decided(Some(s), None, None)
            }
            Outcome::Spliced { snapshot, error } => {
                report.spliced.push(id);
                decided(Some(snapshot), Some(error), None)
            }
            Outcome::Failed { error, class } => {
                report.failed.push(id);
                decided(None, Some(error), Some(class))
            }
            Outcome::Unread { cause, read } => {
                report.unread.push(id);
                let (held, verified, count) = match state.entries.get(&id) {
                    Some(e) => (e.snapshot.clone(), e.verified, e.unread + 1),
                    None => (None, None, 1),
                };
                // The key moved since the snapshot was verified: it no longer
                // describes the store.
                let still_current = read.is_none() || read == verified;
                let mut snapshot = if still_current { held } else { None };
                if count >= MAX_UNREAD {
                    snapshot = None;
                }
                if count == MAX_UNREAD {
                    record = Some(format!("state unreadable for {count} refreshes: {cause}"));
                }
                CacheEntry {
                    key: None,
                    verified,
                    snapshot,
                    error: Some(format!("the profile's state could not be read: {cause}")),
                    class: None,
                    unread: count,
                }
            }
        };
        state.entries.insert(id, entry);
        record
    }
}

/// A database error: the transaction is aborted and the build says nothing
/// about the stored state.
fn is_transient(e: &CompileError) -> bool {
    matches!(e, CompileError::Db(_) | CompileError::LockTimeout(_))
}

/// `read`: the key the build read before `e`; None: it could not be read.
fn unread(id: i64, read: Option<(i64, i64)>, e: String) -> Built {
    tracing::warn!(service_id = id, error = %e, "OPA snapshot: could not read the profile; retrying next period");
    Built {
        key: None,
        outcome: Outcome::Unread { cause: e, read },
        record: None,
    }
}

fn failed(id: i64, key: (i64, i64), error: String, class: &'static str) -> Built {
    tracing::warn!(service_id = id, error = %error, "OPA snapshot build failed; the profile is not built");
    Built {
        key: Some(key),
        outcome: Outcome::Failed {
            error: error.clone(),
            class,
        },
        record: Some(error),
    }
}

/// One profile's build, in its own `REPEATABLE READ, READ ONLY` transaction
/// (rolled back when it returns, before the caller records a failure on the
/// pool).
async fn build_entry(pool: &PgPool, id: i64, previous: Option<Arc<Snapshot>>) -> Built {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return unread(id, None, e.to_string()),
    };
    if let Err(e) = sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
    {
        return unread(id, None, e.to_string());
    }
    let key: (i64, i64) = match sqlx::query_as(
        "SELECT policy_version, tag_version FROM policy.authz_services WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(k) => k,
        Err(e) => return unread(id, None, e.to_string()),
    };
    build_outcome_via(&mut tx, id, key, previous).await
}

/// Steps (a)–(c) of a build at `key`, the key the caller read in its own
/// `REPEATABLE READ, READ ONLY` transaction on `conn`: the stored-state check
/// (C8), data ++ infrastructure, and the splice into `previous` on a
/// data-lowering failure (C4). Never mints ([`MissingUsername::Omit`]).
///
/// **The one place a snapshot is chosen.** The refresher calls it from
/// [`build_entry`]; `/perm/explain` calls it on a cache miss with the cached
/// snapshot as `previous`, so explain answers from what the surface serves.
pub(crate) async fn build_outcome_via(
    conn: &mut sqlx::PgConnection,
    id: i64,
    key: (i64, i64),
    previous: Option<Arc<Snapshot>>,
) -> Built {
    // (a) The stored-state checks (C8).
    match stored_state_refusal(&mut *conn, id).await {
        Ok(Some(msg)) => {
            tracing::warn!(service_id = id, reason = %msg, "OPA snapshot refused: stored state");
            return Built {
                key: Some(key),
                outcome: Outcome::Failed {
                    error: msg.clone(),
                    class: "StoredStateRefused",
                },
                record: Some(msg),
            };
        }
        Ok(None) => {}
        Err(e) => return unread(id, Some(key), e),
    }

    // (b) data ++ infrastructure; (c) on a data-lowering failure, fresh
    // infrastructure alone (C4).
    match snapshot_parts_via(&mut *conn, id, MissingUsername::Omit).await {
        Ok(Some(parts)) => outcome_from_parts(id, key, parts, previous),
        Ok(None) => failed(
            id,
            key,
            "the profile is not a Trino or StarRocks profile".to_string(),
            "NotATrinoProfile",
        ),
        // The transaction is aborted: lowering the infrastructure on it
        // would only fail too.
        Err(e) if is_transient(&e) => unread(id, Some(key), e.to_string()),
        Err(e) => {
            let infra = match lower_infra_via(&mut *conn, id, MissingUsername::Omit).await {
                Ok(Some(i)) => lineage_reads_via(&mut *conn, id)
                    .await
                    .map(|reads| Some((i, reads))),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            };
            outcome_from_data_error(id, key, e, infra, previous)
        }
    }
}

/// (b): the lowered parts into a fresh snapshot at the key the build read. A
/// `Snapshot::build` refusal (a malformed path, an unexpanded member) is a
/// lowering error: the infrastructure lowered at this key is spliced into
/// the previous snapshot as in (c).
fn outcome_from_parts(
    id: i64,
    key: (i64, i64),
    parts: SnapshotParts,
    previous: Option<Arc<Snapshot>>,
) -> Built {
    let infra = (parts.infra.clone(), parts.lineage_reads);
    let lineage_reads = parts.lineage_reads;
    let mut statements = parts.data;
    statements.extend(parts.infra);
    match Snapshot::build(SnapshotInput {
        service_id: id,
        key: parts.key,
        statements,
        classified: parts.classified,
        lineage_principal: crate::opa::build::lineage_principal(),
    }) {
        Ok(s) => Built {
            key: Some(key),
            outcome: Outcome::Rebuilt(s.with_lineage_reads(lineage_reads)),
            record: None,
        },
        Err(e) => spliced_or_failed(id, key, e.to_string(), "SnapshotRefused", infra, previous),
    }
}

/// (c): the data lowering failed with `error`; `infra` is the infrastructure
/// lowered alone on the same transaction.
fn outcome_from_data_error(
    id: i64,
    key: (i64, i64),
    error: CompileError,
    infra: Result<Option<(Vec<Statement>, bool)>, CompileError>,
    previous: Option<Arc<Snapshot>>,
) -> Built {
    if is_transient(&error) {
        return unread(id, Some(key), error.to_string());
    }
    match infra {
        Ok(Some((infra, lineage_reads))) => spliced_or_failed(
            id,
            key,
            error.to_string(),
            compile_error_class(&error),
            (infra, lineage_reads),
            previous,
        ),
        Ok(None) => failed(id, key, error.to_string(), compile_error_class(&error)),
        Err(e) if is_transient(&e) => unread(id, Some(key), e.to_string()),
        Err(e) => failed(
            id,
            key,
            format!("{error}; the infrastructure did not lower either: {e}"),
            "InfraNotLowered",
        ),
    }
}

/// The previous snapshot's data with `infra`, or not built when there is no
/// previous snapshot or the infrastructure does not build.
fn spliced_or_failed(
    id: i64,
    key: (i64, i64),
    error: String,
    class: &'static str,
    (infra, lineage_reads): (Vec<Statement>, bool),
    previous: Option<Arc<Snapshot>>,
) -> Built {
    let Some(previous) = previous else {
        return failed(id, key, error, class);
    };
    match previous
        .with_infra(infra)
        .map(|s| s.with_lineage_reads(lineage_reads))
    {
        Ok(snapshot) => {
            tracing::warn!(
                service_id = id,
                error = %error,
                "OPA snapshot build failed; serving the previous data with fresh infrastructure"
            );
            Built {
                key: Some(key),
                outcome: Outcome::Spliced {
                    snapshot,
                    error: error.clone(),
                },
                record: Some(error),
            }
        }
        Err(e) => failed(
            id,
            key,
            format!("{error}; the infrastructure did not splice: {e}"),
            "InfraNotSpliced",
        ),
    }
}

/// The [`CompileError`] variant's name, and nothing it carries. No wildcard
/// arm: a new variant must be named here before it can be answered. A
/// `Snapshot::build` refusal reached through `build_snapshot_via` is
/// `Db("OPA snapshot: …")`.
pub(crate) fn compile_error_class(e: &CompileError) -> &'static str {
    match e {
        CompileError::Db(m) if m.starts_with("OPA snapshot:") => "SnapshotRefused",
        CompileError::Db(_) => "Db",
        CompileError::LockTimeout(_) => "LockTimeout",
        CompileError::UnsupportedAction { .. } => "UnsupportedAction",
        CompileError::ExpansionCeiling { .. } => "ExpansionCeiling",
        CompileError::ClearanceExpansionCeiling { .. } => "ClearanceExpansionCeiling",
        CompileError::ClearanceMaskUndecidable { .. } => "ClearanceMaskUndecidable",
        CompileError::ProfileExpansionCeiling { .. } => "ProfileExpansionCeiling",
        CompileError::AmbiguousMaskOrFilterArbitration { .. } => "AmbiguousMaskOrFilterArbitration",
        CompileError::UnusableUserRef { .. } => "UnusableUserRef",
        CompileError::ReservedEnginePrincipal { .. } => "ReservedEnginePrincipal",
        CompileError::UnexpandedPrincipalKind { .. } => "UnexpandedPrincipalKind",
        CompileError::InvalidCustomMask { .. } => "InvalidCustomMask",
        CompileError::UnsupportedMaskType { .. } => "UnsupportedMaskType",
        CompileError::MissingTagService { .. } => "MissingTagService",
        CompileError::MissingTagName { .. } => "MissingTagName",
        CompileError::ServiceDefUnreadable { .. } => "ServiceDefUnreadable",
        CompileError::EngineTypeMismatch { .. } => "EngineTypeMismatch",
        CompileError::UnfilterableRowFilterScope { .. } => "UnfilterableRowFilterScope",
        CompileError::EmptyScopeLevel { .. } => "EmptyScopeLevel",
        CompileError::NamedLevelUnderWildcard { .. } => "NamedLevelUnderWildcard",
        CompileError::UnexpressibleExemption { .. } => "UnexpressibleExemption",
        CompileError::HiddenColumnsUnenumerable { .. } => "HiddenColumnsUnenumerable",
        CompileError::InvalidEngineGrant { .. } => "InvalidEngineGrant",
        CompileError::ProfileSetChanged { .. } => "ProfileSetChanged",
        CompileError::HolderGroupNameCollision { .. } => "HolderGroupNameCollision",
        CompileError::Refused(_) => "Refused",
    }
}

/// The first stored-state refusal, or the stored overlap count, of `id`.
async fn stored_state_refusal(
    conn: &mut sqlx::PgConnection,
    id: i64,
) -> Result<Option<String>, String> {
    let refusals = egret_policy::opa_guard::stored_state_refusals_via(conn, id)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(first) = refusals.first() {
        return Ok(Some(first.message()));
    }
    let pairs = crate::overlap::stored_overlaps_of_via(conn, id)
        .await
        .map_err(|e| e.to_string())?
        .len();
    Ok((pairs > 0).then(|| {
        format!(
            "the profile serves {pairs} mask/row-filter pairs whose winner the artifact does not \
             express (see GET /perm/overlaps)"
        )
    }))
}

/// Runs [`SnapshotCache::refresh_once`] every `period` until `shutdown`
/// resolves. A refresh that cannot list the profiles leaves the cache as it
/// was and is retried next period; a refresh that panics is logged at `error`
/// and the loop goes on.
///
/// After each refresh the process reports what it now answers from
/// (`egret_policy::opa_replicas`), when that changed or the last report is
/// [`REPORT_EVERY`] old; a rename waits for that report, and a process whose
/// report is [`ANSWERS_FOR`] old answers nothing. When `shutdown` resolves the
/// refresher stops but requests may still be answered, so the report is only
/// shortened, not withdrawn.
pub fn spawn_snapshot_refresher(
    cache: Arc<SnapshotCache>,
    pool: PgPool,
    period: std::time::Duration,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    let replica = uuid::Uuid::new_v4();
    let reporter = Arc::new(Reporter {
        cache,
        pool: pool.clone(),
        replica,
        last: tokio::sync::Mutex::new(None),
    });
    let ticker = spawn_ticker(period, shutdown, move || {
        let reporter = Arc::clone(&reporter);
        async move { reporter.tick().await }
    });
    tokio::spawn(async move {
        let _ = ticker.await;
        if let Err(e) = egret_policy::opa_replica_stops(&pool, replica).await {
            tracing::warn!(error = %e, "could not report that this process stops answering OPA");
        }
    })
}

/// What was last reported, and when.
type Reported = (Vec<(i64, Option<(i64, i64)>)>, Instant);

/// What one tick of the refresher works on.
struct Reporter {
    cache: Arc<SnapshotCache>,
    pool: PgPool,
    replica: uuid::Uuid,
    last: tokio::sync::Mutex<Option<Reported>>,
}

impl Reporter {
    async fn refresh(&self) -> Option<RefreshReport> {
        self.cache
            .refresh(&self.pool, Some(self.replica))
            .await
            .map_err(|e| tracing::warn!(error = %e, "OPA snapshot refresh failed"))
            .ok()
    }

    /// Report what is held now; when it was made, if it reached the store.
    async fn report(&self, last: &mut Option<Reported>) -> Option<Instant> {
        let held = self.cache.held();
        // Taken before the write, so the row outlives what is counted here.
        let at = Instant::now();
        match egret_policy::report_opa_replica(&self.pool, self.replica, &held, COUNTS_FOR).await {
            Ok(()) => {
                *last = Some((held, at));
                Some(at)
            }
            Err(e) => {
                tracing::warn!(error = %e,
                    "could not report which rules this process answers OPA from; retrying");
                None
            }
        }
    }

    async fn tick(&self) {
        let mut last = self.last.lock().await;
        if self.refresh().await.is_none() {
            return;
        }
        if self.cache.unreported_for().is_some() {
            // Report, then read again: only then is what is held known to
            // be current (see the module docs).
            let Some(at) = self.report(&mut last).await else {
                return;
            };
            if self.refresh().await.is_some() {
                self.cache.answers_again(at);
            }
            return;
        }
        let held = self.cache.held();
        let fresh = last
            .as_ref()
            .is_some_and(|(was, at)| *was == held && at.elapsed() < self.cache.report_every);
        if fresh || (held.is_empty() && last.is_none()) {
            return;
        }
        if let Some(at) = self.report(&mut last).await {
            self.cache.reported(at);
        }
    }
}

/// Runs `tick()` every `period` (the first at once) until `shutdown`
/// resolves. Each tick runs as its own task and is awaited, so a panic in it
/// ends that tick only: it is logged at `error` and the next tick runs.
pub fn spawn_ticker<F, Fut>(
    period: std::time::Duration,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    mut tick: F,
) -> tokio::task::JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        tokio::pin!(shutdown);
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = &mut shutdown => break,
                _ = interval.tick() => {
                    if let Err(e) = tokio::spawn(tick()).await {
                        tracing::error!(error = %e, "OPA snapshot refresh panicked; retrying next period");
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    //! The outcome rules, without a database: C4 with and without a previous
    //! snapshot, an infrastructure failure, the `Snapshot::build` refusal arm,
    //! and a database error (unread).

    use egret_perm::{Principal, PrincipalKind};
    use egret_perm_eval::{Decision, Resource};
    use egret_perm_ir::audience::{Audience, Member, MemberName, Via};
    use egret_perm_ir::statement::{
        Derivation, Effect, InfraKind, InfraObject, Level, Path, Privilege, Source, Target,
    };
    use uuid::Uuid;

    use super::*;

    const ID: i64 = 7;
    const KEY: (i64, i64) = (5, 6);

    fn who(name: MemberName) -> Audience {
        Audience {
            include: vec![Member {
                name,
                via: Via::Direct,
            }],
            except: vec![],
        }
    }

    fn grant_read(user: &str, catalog: &str) -> Statement {
        Statement {
            source: Source::Grant {
                grant_id: Uuid::from_u128(1),
            },
            audience: who(MemberName::User(user.into())),
            target: Target::Path(Path {
                catalog_id: None,
                catalog: catalog.into(),
                schema: Level::Unnamed,
                table: Level::Unnamed,
                column: Level::Unnamed,
            }),
            effect: Effect::Allow {
                privileges: vec![Privilege::Read],
            },
            derivation: Derivation::AsDeclared,
        }
    }

    fn admin(name: MemberName) -> Statement {
        Statement {
            source: Source::Infra {
                kind: InfraKind::AdminAllAccess,
            },
            audience: who(name),
            target: Target::Infra(InfraObject::WholeEp),
            effect: Effect::EnginePrivilege {
                capability: "all".into(),
            },
            derivation: Derivation::AsDeclared,
        }
    }

    fn root() -> Statement {
        admin(MemberName::User("root".into()))
    }

    /// An infrastructure statement `Snapshot::build` refuses.
    fn unexpanded_admin() -> Statement {
        admin(MemberName::Unexpanded(Principal {
            kind: PrincipalKind::Group,
            r#ref: "admins".into(),
        }))
    }

    /// Built at key (1, 1): ann reads `lake`, root holds all-access.
    fn previous() -> Arc<Snapshot> {
        Arc::new(
            Snapshot::build(SnapshotInput {
                service_id: ID,
                key: (1, 1),
                statements: vec![grant_read("ann", "lake"), root()],
                classified: vec![],
                lineage_principal: crate::opa::build::lineage_principal(),
            })
            .expect("the previous snapshot"),
        )
    }

    fn parts(data: Vec<Statement>, infra: Vec<Statement>) -> SnapshotParts {
        SnapshotParts {
            key: KEY,
            data,
            infra,
            lineage_reads: false,
            classified: vec![],
        }
    }

    fn reads(s: &Snapshot, user: &str) -> bool {
        let t = Resource::Table {
            catalog: "lake".into(),
            schema: "s".into(),
            table: "t".into(),
            columns: vec!["id".into()],
        };
        matches!(
            s.decide(user, "SelectFromColumns", &t),
            Decision::Allow { .. }
        )
    }

    fn creates(s: &Snapshot, user: &str) -> bool {
        let t = Resource::Table {
            catalog: "lake".into(),
            schema: "s".into(),
            table: "new_t".into(),
            columns: vec![],
        };
        matches!(s.decide(user, "CreateTable", &t), Decision::Allow { .. })
    }

    fn not_built(b: &Built) -> &str {
        assert_eq!(b.key, Some(KEY), "a not-built outcome remembers its key");
        match &b.outcome {
            Outcome::Failed { error, .. } => {
                assert_eq!(b.record.as_deref(), Some(error.as_str()));
                error
            }
            _ => panic!("expected not built"),
        }
    }

    fn user_ref_error() -> CompileError {
        CompileError::UnusableUserRef {
            r#ref: "bad@ref".into(),
        }
    }

    #[test]
    fn well_formed_parts_are_rebuilt_at_the_key_read() {
        // Arrange
        let p = parts(vec![grant_read("ann", "lake")], vec![root()]);

        // Act
        let b = outcome_from_parts(ID, KEY, p, Some(previous()));

        // Assert
        assert_eq!(b.key, Some(KEY));
        assert!(b.record.is_none());
        let Outcome::Rebuilt(s) = b.outcome else {
            panic!("expected rebuilt")
        };
        assert_eq!(s.key(), KEY);
        assert!(reads(&s, "ann") && creates(&s, "root"));
    }

    #[test]
    fn a_malformed_data_path_splices_fresh_infra_into_the_previous_snapshot() {
        // Arrange: the admin was disabled (no infra), and a data path is malformed.
        let p = parts(vec![grant_read("bob", "")], vec![]);

        // Act
        let b = outcome_from_parts(ID, KEY, p, Some(previous()));

        // Assert
        assert_eq!(b.key, Some(KEY));
        let Outcome::Spliced { snapshot, error } = b.outcome else {
            panic!("expected spliced")
        };
        assert!(error.contains("an empty catalog"), "{error}");
        assert_eq!(b.record.as_deref(), Some(error.as_str()));
        assert!(
            !creates(&snapshot, "root"),
            "the disabled admin keeps all-access"
        );
        assert!(reads(&snapshot, "ann"), "the previous data is kept");
        assert_eq!(
            snapshot.key(),
            (1, 1),
            "the data's key is the previous build's"
        );
    }

    #[test]
    fn a_malformed_data_path_with_no_previous_snapshot_is_not_built() {
        // Arrange
        let p = parts(vec![grant_read("bob", "")], vec![root()]);

        // Act
        let b = outcome_from_parts(ID, KEY, p, None);

        // Assert
        assert!(not_built(&b).contains("an empty catalog"));
    }

    #[test]
    fn a_malformed_infra_statement_is_not_built_even_with_a_previous_snapshot() {
        // Arrange
        let p = parts(vec![grant_read("ann", "lake")], vec![unexpanded_admin()]);

        // Act
        let b = outcome_from_parts(ID, KEY, p, Some(previous()));

        // Assert
        assert!(not_built(&b).contains("unexpanded"), "{}", not_built(&b));
    }

    #[test]
    fn a_data_lowering_failure_with_no_previous_snapshot_is_not_built() {
        // Act
        let b = outcome_from_data_error(
            ID,
            KEY,
            user_ref_error(),
            Ok(Some((vec![root()], false))),
            None,
        );

        // Assert
        assert_eq!(not_built(&b), user_ref_error().to_string());
    }

    #[test]
    fn a_data_lowering_failure_splices_fresh_infra() {
        // Act
        let b = outcome_from_data_error(
            ID,
            KEY,
            user_ref_error(),
            Ok(Some((vec![], false))),
            Some(previous()),
        );

        // Assert
        assert_eq!(b.key, Some(KEY));
        let Outcome::Spliced { snapshot, .. } = b.outcome else {
            panic!("expected spliced")
        };
        assert!(!creates(&snapshot, "root") && reads(&snapshot, "ann"));
    }

    #[test]
    fn an_infra_lowering_failure_is_not_built_even_with_a_previous_snapshot() {
        // Act
        let b = outcome_from_data_error(
            ID,
            KEY,
            user_ref_error(),
            Err(user_ref_error()),
            Some(previous()),
        );

        // Assert
        assert!(not_built(&b).contains("the infrastructure did not lower either"));
    }

    #[test]
    fn a_database_error_at_the_verified_key_is_unread_unrecorded_and_keeps_the_held_snapshot() {
        let cache = SnapshotCache::default();
        let mut report = RefreshReport::default();
        let ready = outcome_from_parts(
            ID,
            KEY,
            parts(vec![grant_read("ann", "lake")], vec![root()]),
            None,
        );
        cache.apply(ID, ready, &mut report);
        let db = || CompileError::Db("connection reset by peer".into());
        let lock = || CompileError::LockTimeout("lock timeout".into());
        for (data, infra) in [
            (db(), Ok(Some((vec![], false)))),
            (lock(), Ok(Some((vec![], false)))),
            (user_ref_error(), Err(db())),
        ] {
            // Act
            let b = outcome_from_data_error(ID, KEY, data, infra, Some(previous()));
            assert_eq!(b.key, None, "an unread build remembers no key");
            assert!(b.record.is_none(), "an unread build records nothing");
            let mut report = RefreshReport::default();
            cache.apply(ID, b, &mut report);

            // Assert
            assert_eq!(report.unread, vec![ID]);
            let Lookup::Ready(s) = cache.get(ID) else {
                panic!(
                    "a database error denied a Ready profile: {:?}",
                    cache.get(ID)
                )
            };
            assert!(reads(&s, "ann") && creates(&s, "root"));
            let state = cache.state.read().unwrap();
            assert_eq!(state.entries[&ID].key, None, "retried next period");
        }
    }

    /// A cache holding a Ready snapshot verified at `KEY`.
    fn ready_cache() -> SnapshotCache {
        let cache = SnapshotCache::default();
        let built = outcome_from_parts(
            ID,
            KEY,
            parts(vec![grant_read("ann", "lake")], vec![root()]),
            None,
        );
        assert!(cache
            .apply(ID, built, &mut RefreshReport::default())
            .is_none());
        assert!(matches!(cache.get(ID), Lookup::Ready(_)));
        cache
    }

    fn apply(cache: &SnapshotCache, built: Built) -> Option<String> {
        cache.apply(ID, built, &mut RefreshReport::default())
    }

    fn is_ready(cache: &SnapshotCache) -> bool {
        matches!(cache.get(ID), Lookup::Ready(_))
    }

    #[test]
    fn a_moved_key_then_a_database_error_denies_rather_than_serving_the_held_snapshot() {
        let moved = (KEY.0 + 1, KEY.1);
        for built in [
            // The data lowering failed after the key was read.
            outcome_from_data_error(
                ID,
                moved,
                CompileError::Db("connection reset".into()),
                Ok(None),
                Some(previous()),
            ),
            // The infrastructure lowering failed after the key was read.
            outcome_from_data_error(
                ID,
                moved,
                user_ref_error(),
                Err(CompileError::LockTimeout("lock timeout".into())),
                Some(previous()),
            ),
            // A stored-state query failed after the key was read.
            unread(ID, Some(moved), "decode error".into()),
        ] {
            // Arrange
            let cache = ready_cache();

            // Act
            let record = apply(&cache, built);

            // Assert
            assert!(record.is_none(), "one unread records nothing");
            assert!(
                matches!(cache.get(ID), Lookup::NotBuilt { error: Some(ref e) } if e.contains("could not be read")),
                "the held snapshot was served past a moved key: {:?}",
                cache.get(ID)
            );
            assert_eq!(cache.state.read().unwrap().entries[&ID].key, None);
            // An unknown key afterwards does not bring it back.
            apply(&cache, unread(ID, None, "connection refused".into()));
            assert!(!is_ready(&cache));
        }
    }

    #[test]
    fn an_unknown_key_then_a_database_error_keeps_the_held_snapshot() {
        // Arrange
        let cache = ready_cache();

        // Act: begin, SET TRANSACTION or the key read failed.
        let record = apply(&cache, unread(ID, None, "connection refused".into()));

        // Assert
        assert!(record.is_none());
        assert!(is_ready(&cache), "{:?}", cache.get(ID));
        assert_eq!(
            cache.state.read().unwrap().entries[&ID].key,
            None,
            "retried"
        );

        // Act: next period the key reads as the verified one, and a later step fails.
        apply(&cache, unread(ID, Some(KEY), "decode error".into()));

        // Assert: the key did not move, so the snapshot still describes the store.
        assert!(is_ready(&cache), "{:?}", cache.get(ID));
    }

    #[test]
    fn the_unread_bound_drops_the_held_snapshot_and_records_once() {
        // Arrange
        let cache = ready_cache();
        let blip = || unread(ID, None, "connection refused".into());

        // Act / Assert: below the bound, kept and unrecorded.
        for n in 1..MAX_UNREAD {
            assert_eq!(apply(&cache, blip()), None, "refresh {n}");
            assert!(is_ready(&cache), "refresh {n}");
        }
        // At the bound: dropped, recorded once.
        assert_eq!(
            apply(&cache, blip()),
            Some(format!(
                "state unreadable for {MAX_UNREAD} refreshes: connection refused"
            ))
        );
        assert!(!is_ready(&cache));
        // Past it: still dropped, not recorded again.
        assert_eq!(apply(&cache, blip()), None);
        assert!(!is_ready(&cache));

        // Any other outcome resets the count.
        let rebuilt = outcome_from_parts(
            ID,
            KEY,
            parts(vec![grant_read("ann", "lake")], vec![root()]),
            None,
        );
        assert_eq!(apply(&cache, rebuilt), None);
        assert!(is_ready(&cache));
        for n in 1..MAX_UNREAD {
            assert_eq!(apply(&cache, blip()), None, "after reset, refresh {n}");
            assert!(is_ready(&cache), "after reset, refresh {n}");
        }
        assert!(apply(&cache, blip()).is_some(), "the bound fires again");
        assert!(!is_ready(&cache));
    }

    #[test]
    fn answering_again_drops_what_the_refresh_could_not_read() {
        // Arrange: lapsed, and the snapshot kept through an unread refresh.
        let cache = ready_cache();
        cache.reported(Instant::now() - ANSWERS_FOR);
        assert!(cache.unreported_for().is_some());
        apply(&cache, unread(ID, None, "connection refused".into()));
        assert!(is_ready(&cache));

        // Act
        cache.answers_again(Instant::now());

        // Assert
        assert!(cache.unreported_for().is_none());
        assert!(!is_ready(&cache), "{:?}", cache.get(ID));
    }

    /// Only the refresh made after a new report ends a lapse.
    #[tokio::test]
    async fn renewing_between_builds_does_not_end_a_lapse() {
        let url = egret_test_db::url().await.expect("a test database");
        let db = egret_metastore::Db::connect(&url, 2)
            .await
            .expect("connect");
        db.migrate().await.expect("migrate");
        let cache = ready_cache();
        cache.reported(Instant::now() - ANSWERS_FOR);

        cache.renew_report(&db.pool, Uuid::new_v4(), &[]).await;

        assert!(cache.unreported_for().is_some());
    }

    #[test]
    fn a_process_answers_until_its_report_is_answers_for_old() {
        let cache = SnapshotCache::default();
        assert!(cache.unreported_for().is_none(), "nothing reported yet");
        cache.reported(Instant::now() - ANSWERS_FOR + Duration::from_secs(5));
        assert!(cache.unreported_for().is_none());
        cache.reported(Instant::now() - ANSWERS_FOR);
        assert!(cache.unreported_for().is_some());
        // A rename stops waiting later than the process stops answering.
        assert!(ANSWERS_FOR + REPORT_EVERY <= COUNTS_FOR);
        assert!(
            REPORT_EVERY * 3 < ANSWERS_FOR,
            "a few failed reports refuse nothing"
        );
    }

    #[test]
    fn a_database_error_with_no_previous_snapshot_stays_not_built() {
        // Arrange
        let cache = SnapshotCache::default();
        let b = outcome_from_data_error(
            ID,
            KEY,
            CompileError::Db("connection reset".into()),
            Ok(None),
            None,
        );

        // Act
        cache.apply(ID, b, &mut RefreshReport::default());

        // Assert
        assert!(
            matches!(cache.get(ID), Lookup::NotBuilt { error: Some(ref e) } if e.contains("could not be read")),
            "{:?}",
            cache.get(ID)
        );
    }

    #[tokio::test]
    async fn a_panicking_tick_does_not_stop_later_ticks() {
        // Arrange: the first tick panics, the later ones count.
        use std::sync::atomic::{AtomicUsize, Ordering};
        let ticks = Arc::new(AtomicUsize::new(0));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let counted = Arc::clone(&ticks);
        let handle = spawn_ticker(
            std::time::Duration::from_millis(10),
            async {
                let _ = stopped.await;
            },
            move || {
                let n = counted.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert!(n != 0, "the first tick panics (expected in this test)");
                }
            },
        );

        // Act
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let running = !handle.is_finished();
        let _ = stop.send(());
        let joined = tokio::time::timeout(std::time::Duration::from_secs(5), handle).await;

        // Assert
        assert!(running, "a panicking tick ended the loop");
        assert!(ticks.load(Ordering::SeqCst) >= 3, "later ticks ran");
        joined
            .expect("stops at shutdown")
            .expect("the loop itself never panics");
    }
}
