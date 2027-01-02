//! The session state machine: `starting -> provisioning -> ready -> stopping -> stopped`, and
//! `failed` from any step before `ready`.
//!
//! Every transition is a compare-and-set on the row, so a stop racing a start cannot be
//! overwritten: the loser notices (`false`) and cleans up its own pod. A session belongs to one
//! (user, project); lookups always carry both, so another user's session is simply absent.

use egret_core::{Error, Result};
use egret_dbt_api::{DbtProjectDto, DbtSessionDto, DbtSessionState as S};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use uuid::Uuid;

use crate::launcher::{
    DbtSessionLauncher, LaunchSpec, PersonalSchemaProvisioner, ProvisionRequest, VolumeCleanup,
};
use crate::session_store::{is_live, SessionRecord, SessionRepo};

/// How the server reaches a running session server. Held in memory only.
#[derive(Clone)]
pub struct Runtime {
    pub endpoint: String,
    pub bearer: String,
    /// The git sidecar: where egret registers credential grants, and the token for it. The
    /// session server container never holds this token.
    pub git_endpoint: String,
    pub git_bearer: String,
    /// The HTTP client for this pod: plain, or (`dbt.pod.tls`) mTLS pinned to this pod's name.
    pub client: reqwest::Client,
    /// When the pod's TLS certificate ends; the reaper stops the session before that.
    pub tls_not_after: Option<chrono::DateTime<chrono::Utc>>,
    /// The pod these belong to. A row that now names another pod (the session was started
    /// again) makes a cached runtime stale.
    pub pod_ref: String,
    /// The working copy has been cloned (first proxied call does it, once).
    pub init: Arc<tokio::sync::Mutex<bool>>,
    /// What the last `/init` said is pending (`default_branch_pending: ...`), shown on the
    /// session until the next init clears it.
    pub warning: Arc<std::sync::Mutex<Option<String>>>,
}

pub struct SessionManager {
    repo: SessionRepo,
    launcher: Arc<dyn DbtSessionLauncher>,
    provisioner: Arc<dyn PersonalSchemaProvisioner>,
    idle: Duration,
    provision_timeout: Duration,
    runtimes: Mutex<HashMap<Uuid, Runtime>>,
    /// One slot per session being adopted: the lock serialises that session's adopts (a burst
    /// of requests adopts its pod once) and holds when its last adopt failed, to back off.
    /// Sessions do not wait for each other: a slow adopt blocks only its own session.
    adopting: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<Option<std::time::Instant>>>>>,
    /// Where system actions (reaper, reconcile) are audited; set once at wiring.
    audit: OnceLock<egret_audit::AuditSink>,
    client: reqwest::Client,
    /// The CA pods and egret's client certificates come from, when `dbt.pod.tls` is on.
    ca: OnceLock<Arc<crate::tls::DbtCa>>,
    /// Test hook: poison the pod cell the next `start` creates, before the watcher reads it.
    #[cfg(test)]
    poison_pod_cell: std::sync::atomic::AtomicBool,
}

/// After a failed lazy adopt, the same session is not tried again for this long: its requests
/// answer `session_not_ready` at once instead of each one asking the cluster.
const ADOPT_BACKOFF: Duration = Duration::from_secs(5);

/// A `stopping` session whose stop failed (or was lost) is retried this long after the attempt.
const STOP_RETRY: Duration = Duration::from_secs(300);

/// Why a start stopped before `ready`; stored in the row and shown to the user, so it keeps one
/// line, drops the session bearer and any `user:password@` in a URL, and is length-capped.
fn clip(msg: &str) -> String {
    safe_error(msg, &[])
}

fn safe_error(msg: &str, secrets: &[&str]) -> String {
    let mut line = crate::git::redact(msg, secrets);
    while let Some(at) = userinfo_at(&line) {
        line.replace_range(at.0..at.1, "***");
    }
    line.chars().take(300).collect()
}

/// The `user:password` span of the first `scheme://user:password@host` in `s`.
fn userinfo_at(s: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(i) = s[from..].find("://") {
        let start = from + i + 3;
        let rest = &s[start..];
        let end = rest.find(['/', ' ', '\t']).unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@') {
            if &rest[..at] != "***" {
                return Some((start, start + at));
            }
        }
        from = start;
    }
    None
}

/// Longest schema name egret issues: inside every engine's identifier limit.
pub const MAX_SCHEMA_LEN: usize = 63;

/// The user's personal schema name: `dbt_<local part>_<6 hex of sha256(user id)>`, always. The
/// suffix is never optional, so a user whose local part equals a shared schema (`analytics`)
/// can never be granted that schema. A single name, derived from the user id; the local part
/// is cut so the whole name fits [`MAX_SCHEMA_LEN`] and the suffix is kept. (Rows already in
/// `dbt.personal_schemas` keep the name they were issued.)
pub fn schema_candidates(email: &str, user: Uuid) -> Vec<String> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(user.as_bytes());
    let suffix = &hex::encode(digest)[..6];
    let base = schema_base(email);
    let keep = MAX_SCHEMA_LEN - 1 - suffix.len();
    let base: String = base.chars().take(keep).collect();
    vec![format!("{base}_{suffix}")]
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

/// Lock `m`, recovering its contents if a previous holder panicked (the lock is poisoned).
///
/// Recovery is safe for every mutex this guards here. `runtimes` is a cache of owned `Runtime`
/// handles (`get`/`insert`/`remove` only); `adopting` is a map of per-session slots whose worst
/// stale state is an extra entry that the next `retain` drops; `pod_cell` is an
/// `Option<pod_ref>` used by the start watcher to stop a pod. Each mutation is a single
/// infallible map/cell operation with no user code or `.await` while the lock is held, so a
/// panic mid-critical-section leaves either the old or the new state, never a half-updated
/// value: a stale cache entry is overwritten or removed on the next access, a leftover pod
/// ref is exactly what the watcher must stop, and a missing one means there is no pod to stop.
/// Continuing therefore keeps live sessions usable instead of poisoning the whole manager.
fn lock_recover<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
static PANIC_HOOK_LOCK: Mutex<()> = Mutex::new(());

/// Poison `mutex` by panicking while holding it, without printing the deliberate panic.
#[cfg(test)]
fn poison_while_holding<T: Send>(mutex: &Mutex<T>, message: &'static str) {
    let _serial = PANIC_HOOK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let poisoned = std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let _guard = mutex.lock().unwrap();
                panic!("{message}");
            })
            .join()
    });
    std::panic::set_hook(previous);
    assert!(poisoned.is_err());
    assert!(mutex.is_poisoned());
}

impl SessionManager {
    fn runtimes(&self) -> MutexGuard<'_, HashMap<Uuid, Runtime>> {
        lock_recover(&self.runtimes)
    }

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
            adopting: Mutex::new(HashMap::new()),
            audit: OnceLock::new(),
            client: crate::proxy::http_client(),
            ca: OnceLock::new(),
            #[cfg(test)]
            poison_pod_cell: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Turn on mTLS to the pods (`dbt.pod.tls`): sessions started from now on get a certificate
    /// signed by this CA. Without it everything stays plain HTTP.
    pub fn set_ca(&self, ca: Arc<crate::tls::DbtCa>) {
        let _ = self.ca.set(ca);
    }

    /// The client for one pod: the shared plain one, or an mTLS one pinned to its route.
    fn client_for(
        &self,
        endpoint: &str,
        tls: Option<&crate::tls::TlsRoute>,
    ) -> std::result::Result<reqwest::Client, String> {
        let Some(route) = tls else {
            // With TLS on, a plain pod (started before it was switched on) is not reused: the
            // caller stops it and the session starts again with a certificate.
            if self.ca.get().is_some() {
                return Err("the pod does not serve TLS".to_string());
            }
            return Ok(self.client.clone());
        };
        let ca = self
            .ca
            .get()
            .ok_or_else(|| "the pod serves TLS but dbt.pod.tls is off".to_string())?;
        let port = url::Url::parse(endpoint)
            .ok()
            .and_then(|u| u.port())
            .ok_or_else(|| "the pod endpoint has no port".to_string())?;
        ca.client_for(route, port)
    }

    /// Audit the actions egret takes on its own (idle stop, restart reconcile) under the system
    /// actor. Optional: without a sink they are only logged.
    pub fn set_audit(&self, sink: egret_audit::AuditSink) {
        let _ = self.audit.set(sink);
    }

    async fn audit_system(&self, rec: &SessionRecord, action: &str, reason: &str) {
        let Some(sink) = self.audit.get() else { return };
        let ws = self
            .repo
            .workspace_of(rec.dto.project_id)
            .await
            .ok()
            .flatten();
        sink.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: ws,
            action: action.into(),
            resource_type: "dbt_session".into(),
            resource_id: Some(rec.dto.id.to_string()),
            detail: serde_json::json!({
                "actor": "system", "reason": reason,
                "project_id": rec.dto.project_id, "user_id": rec.user_id,
            }),
        });
    }

    pub fn client(&self) -> reqwest::Client {
        self.client.clone()
    }

    pub fn runtime(&self, session: Uuid) -> Option<Runtime> {
        self.runtimes().get(&session).cloned()
    }

    /// The runtime of a `ready` session, adopting the pod when another replica started it.
    ///
    /// A request can reach any replica, but a runtime (endpoint, bearer) lives in the memory of
    /// the one that launched the session. With a launcher that survives restarts (Kubernetes) a
    /// replica that lacks it rebuilds it from the cluster (`launcher.adopt`, which checks the
    /// pod's labels) and caches it, so the next request is a map lookup. The adopt is read-only:
    /// `dbt.sessions.owner` stays with the replica that owns the session, and so does the
    /// watcher of its commands (a command is only ever followed by the replica that started
    /// it, or the one that reclaimed it). A failed adopt changes nothing in the database and
    /// is not retried for `ADOPT_BACKOFF`. Other launchers keep the single-node behaviour: no
    /// runtime means `None`.
    ///
    /// `pod_ref` is the pod the database row names for this (ready) session, read by the caller
    /// together with the session itself, so a request costs one read: a runtime cached for
    /// another pod (the session was stopped and started again elsewhere) is dropped and
    /// adopted afresh.
    pub async fn runtime_or_adopt(&self, id: Uuid, pod_ref: Option<&str>) -> Option<Runtime> {
        if !self.launcher.survives_restart() {
            return self.runtime(id);
        }
        let fresh = |me: &Self| match me.runtime(id) {
            Some(rt) if pod_ref == Some(rt.pod_ref.as_str()) => Some(rt),
            Some(_) => {
                me.forget(id);
                None
            }
            None => None,
        };
        if let Some(rt) = fresh(self) {
            return Some(rt);
        }
        let slot = {
            let mut m = lock_recover(&self.adopting);
            // Forget slots of finished work (nobody holds them, no failure to remember).
            m.retain(|k, v| {
                *k == id
                    || Arc::strong_count(v) > 1
                    || v.try_lock()
                        .map(|f| f.is_some_and(|t| t.elapsed() < ADOPT_BACKOFF))
                        .unwrap_or(true)
            });
            m.entry(id).or_default().clone()
        };
        let mut last_failed = slot.lock().await;
        // Another request adopted it while this one waited for the slot.
        if let Some(rt) = fresh(self) {
            return Some(rt);
        }
        if last_failed.is_some_and(|t| t.elapsed() < ADOPT_BACKOFF) {
            return None;
        }
        let adopted = match pod_ref {
            Some(p) => self.launcher.adopt(p).await,
            None => Err("the session has no ready pod".into()),
        };
        match adopted {
            Ok(a) => {
                let client = match self.client_for(&a.endpoint, a.tls.as_ref()) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!(session = %id, error = %e, "dbt: adopted pod unreachable securely");
                        *last_failed = Some(std::time::Instant::now());
                        return None;
                    }
                };
                *last_failed = None;
                let rt = Runtime {
                    tls_not_after: a.tls.as_ref().map(|t| t.not_after),
                    client,
                    endpoint: a.endpoint,
                    bearer: a.bearer,
                    git_endpoint: a.git_endpoint,
                    git_bearer: a.git_bearer,
                    pod_ref: pod_ref.unwrap_or_default().to_string(),
                    // Not known to be cloned: the first call re-runs /init, a no-op on an
                    // existing working copy.
                    init: Arc::new(tokio::sync::Mutex::new(false)),
                    warning: Arc::new(std::sync::Mutex::new(None)),
                };
                self.runtimes().insert(id, rt.clone());
                Some(rt)
            }
            Err(e) => {
                tracing::warn!(session = %id, error = %safe_error(&e, &[]), "dbt: lazy adopt failed");
                *last_failed = Some(std::time::Instant::now());
                None
            }
        }
    }

    /// Drop a cached runtime of a session that is no longer `ready` (it ended on another
    /// replica, which cannot reach this one's memory).
    pub fn forget(&self, id: Uuid) {
        self.runtimes().remove(&id);
    }

    /// The caller's newest session for the project.
    pub async fn current(&self, project: Uuid, user: Uuid) -> Result<Option<DbtSessionDto>> {
        Ok(self.current_with_pod(project, user).await?.map(|r| r.0))
    }

    /// `current` plus the pod the row names (one read, for the proxy's adopt check).
    pub async fn current_with_pod(
        &self,
        project: Uuid,
        user: Uuid,
    ) -> Result<Option<(DbtSessionDto, Option<String>)>> {
        Ok(self
            .repo
            .latest(project, user)
            .await?
            .map(|r| (r.dto, r.pod_ref)))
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
        // Granted once per (user, catalog) and never re-issued: see `dbt.personal_schemas`.
        let schema = self
            .repo
            .personal_schema(user, &project.dev_catalog, &schema_candidates(email, user))
            .await?;
        self.repo
            .clear_schema_revoked(user, &project.dev_catalog)
            .await?;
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
        let dbt_version = project.dbt_version.clone();
        // The pod may exist before its reference is recorded; the cell lets the watcher below
        // stop it if the start task panics in that window.
        let pod_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        #[cfg(test)]
        if self
            .poison_pod_cell
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            poison_while_holding(&pod_cell, "poison pod_cell");
        }
        let work = {
            let (this, cell) = (Arc::clone(&this), Arc::clone(&pod_cell));
            tokio::spawn(
                async move { this.bring_up(rec, volume_key, req, cell, dbt_version).await },
            )
        };
        let id = dto.id;
        tokio::spawn(async move {
            if work.await.is_err() {
                let pod = lock_recover(&pod_cell).take();
                if let Some(p) = &pod {
                    let _ = this.launcher.stop(p).await;
                }
                this.runtimes().remove(&id);
                let from = [S::Starting, S::Provisioning];
                let why = Some("internal error while starting the session");
                if !this
                    .repo
                    .transition(id, &from, S::Failed, why)
                    .await
                    .unwrap_or(false)
                {
                    let _ = this
                        .repo
                        .transition(id, &[S::Stopping], S::Stopped, None)
                        .await;
                }
            }
        });
        Ok(dto)
    }

    async fn fail(&self, id: Uuid, pod: Option<&str>, why: &str) {
        if let Some(p) = pod {
            let _ = self.launcher.stop(p).await;
        }
        self.runtimes().remove(&id);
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

    async fn bring_up(
        &self,
        rec: SessionRecord,
        volume_key: String,
        req: ProvisionRequest,
        pod_cell: Arc<Mutex<Option<String>>>,
        dbt_version: String,
    ) {
        let id = rec.dto.id;
        let bearer = random_token();
        let git_bearer = random_token();
        let tls = match self.ca.get().map(|ca| ca.issue_pod(id)) {
            None => None,
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => {
                tracing::warn!(session = %id, error = %e, "dbt: cannot issue the pod certificate");
                return self
                    .fail(id, None, "cannot issue the pod certificate")
                    .await;
            }
        };
        let spec = LaunchSpec {
            session_id: id,
            volume_key,
            bearer: bearer.clone(),
            git_bearer: git_bearer.clone(),
            tls,
            dbt_version,
        };
        let launched = match self.launcher.launch(&spec).await {
            Ok(l) => l,
            Err(e) => return self.fail(id, None, &safe_error(&e, &[&bearer])).await,
        };
        *lock_recover(&pod_cell) = Some(launched.pod_ref.clone());
        let client = match self.client_for(&launched.endpoint, launched.tls.as_ref()) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(session = %id, error = %e, "dbt: cannot build the pod client");
                return self
                    .fail(id, Some(&launched.pod_ref), "cannot reach the pod securely")
                    .await;
            }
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
        self.runtimes().insert(
            id,
            Runtime {
                endpoint: launched.endpoint.clone(),
                bearer: bearer.clone(),
                git_endpoint: launched.git_endpoint.clone(),
                git_bearer: git_bearer.clone(),
                client,
                tls_not_after: launched.tls.as_ref().map(|t| t.not_after),
                pod_ref: launched.pod_ref.clone(),
                init: Arc::new(tokio::sync::Mutex::new(false)),
                warning: Arc::new(std::sync::Mutex::new(None)),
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
            return self
                .fail(id, Some(&launched.pod_ref), &safe_error(&e, &[&bearer]))
                .await;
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
        self.runtimes().remove(&id);
        let _ = self
            .repo
            .transition(id, &[S::Stopping], S::Stopped, None)
            .await;
    }

    /// Stop the caller's live session; `None` when the caller has none. Idempotent on a session
    /// that is already stopped, and a retry on one stuck in `stopping`. The working copy stays.
    pub async fn stop(&self, project: Uuid, user: Uuid) -> Result<Option<DbtSessionDto>> {
        let Some(rec) = self.repo.latest(project, user).await? else {
            return Ok(None);
        };
        if !is_live(rec.dto.state) {
            return Ok(Some(rec.dto));
        }
        self.stop_record(&rec, None).await?;
        Ok(self.repo.get(rec.dto.id).await?.map(|r| r.dto))
    }

    /// Take the session down. `idle_before` (reaper only) re-checks idleness in the same
    /// statement that starts the stop. If the launcher cannot stop the pod the row STAYS
    /// `stopping` with the reason, so the next stop, the reaper or project delete retries; it is
    /// never left looking finished while a pod runs.
    async fn stop_record(
        &self,
        rec: &SessionRecord,
        idle_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<bool> {
        let id = rec.dto.id;
        if !self.repo.begin_stop(id, idle_before).await? {
            return Ok(false);
        }
        // Re-read: `pod_ref` is set by the start path, which may have finished since `rec`.
        let pod = self.repo.get(id).await?.and_then(|r| r.pod_ref);
        if let Some(p) = pod {
            if let Err(e) = self.launcher.stop(&p).await {
                let why = format!("stop failed, will retry: {}", safe_error(&e, &[]));
                let _ = self
                    .repo
                    .transition(id, &[S::Stopping], S::Stopping, Some(&clip(&why)))
                    .await;
                return Err(Error::Internal(anyhow::anyhow!(
                    "cannot stop the session pod"
                )));
            }
            self.runtimes().remove(&id);
            self.repo
                .transition(id, &[S::Stopping], S::Stopped, None)
                .await?;
        }
        // No pod yet: the start path sees the CAS fail and calls `abandon`, which settles it.
        Ok(true)
    }

    /// The pod refused the connection although the session is `ready`: it is gone. Mark the
    /// session failed (the user can start a new one), drop the runtime and stop the pod if the
    /// launcher still knows it. Does nothing if the session already left `ready`.
    pub async fn mark_unreachable(&self, id: Uuid) -> Result<()> {
        let pod = self.repo.get(id).await?.and_then(|r| r.pod_ref);
        if !self
            .repo
            .transition(
                id,
                &[S::Ready],
                S::Failed,
                Some("the session server is unreachable"),
            )
            .await?
        {
            return Ok(());
        }
        self.runtimes().remove(&id);
        if let Some(p) = pod {
            let _ = self.launcher.stop(&p).await;
        }
        Ok(())
    }

    /// The TLS handshake with a `ready` session's pod failed: fail the session with
    /// `session_tls_failed: ...` (the UI reads the prefix), drop the runtime and stop the pod, so
    /// that "Reopen session" starts a pod with a fresh certificate. No certificate detail in the
    /// text. Does nothing if the session already left `ready`.
    pub async fn mark_tls_failed(&self, id: Uuid) -> Result<()> {
        self.fail_ready(
            id,
            "session_tls_failed: the pod did not accept the secure connection",
        )
        .await
    }

    /// A `ready` session whose working copy cannot be opened as configured: fail it with the
    /// reason (shown as `error`), drop the runtime and stop the pod. Does nothing if the session
    /// already left `ready`.
    pub async fn fail_ready(&self, id: Uuid, why: &str) -> Result<()> {
        let pod = self.repo.get(id).await?.and_then(|r| r.pod_ref);
        if !self
            .repo
            .transition(id, &[S::Ready], S::Failed, Some(&clip(why)))
            .await?
        {
            return Ok(());
        }
        self.runtimes().remove(&id);
        if let Some(p) = pod {
            let _ = self.launcher.stop(&p).await;
        }
        Ok(())
    }

    /// Stop every live session of a project (project delete or a change to what a clone
    /// holds), retrying ones stuck `stopping`. Returns the sessions it took down so the caller
    /// can audit them.
    pub async fn stop_project(&self, project: Uuid) -> Result<Vec<DbtSessionDto>> {
        let mut stopped = Vec::new();
        for rec in self.repo.live_for_project(project).await? {
            if self.stop_record(&rec, None).await? {
                stopped.push(rec.dto.clone());
            }
        }
        Ok(stopped)
    }

    /// Who loses their personal-schema grant when `project` is deleted. Call before the delete.
    pub async fn plan_grant_revocation(
        &self,
        project: &DbtProjectDto,
    ) -> Result<Vec<(Uuid, String)>> {
        self.repo
            .grants_to_revoke(project.id, &project.dev_catalog)
            .await
    }

    /// Withdraw the planned grants. Returns `(revoked, failed)`; a failure is logged and
    /// counted, never raised, so a stuck engine cannot make a project undeletable.
    pub async fn revoke_grants(
        &self,
        ws: Uuid,
        project: &DbtProjectDto,
        plan: &[(Uuid, String)],
    ) -> (usize, usize) {
        let (mut done, mut failed) = (0, 0);
        for (user, schema) in plan {
            let req = ProvisionRequest {
                workspace_id: ws,
                user_id: *user,
                engine_database_id: project.engine_database_id,
                catalog: project.dev_catalog.clone(),
                schema: schema.clone(),
            };
            match self.provisioner.revoke(&req).await {
                Ok(true) => done += 1,
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(project = %project.id, user = %user, error = %e,
                        "could not revoke a personal schema grant");
                    failed += 1;
                }
            }
        }
        (done, failed)
    }

    /// Periodic: take back the personal-schema grants of users who were deleted or deactivated
    /// (the delete and the status change live in egret-auth, which cannot call into dbt). Safe
    /// on every replica: the revoke serializes on the grant's advisory lock and is idempotent.
    /// Live sessions of those users are stopped first (audited as `dbt_session:user_removed_stop`). A
    /// row is marked once its grant is gone, so it is not looked at again; a failure is retried
    /// next time. Returns `(revoked, failed)`.
    pub async fn reap_removed_users(&self) -> Result<(usize, usize)> {
        let (mut done, mut failed) = (0, 0);
        for (user, catalog, schema) in self.repo.removed_user_schemas(100).await? {
            // The account is gone or disabled: its sessions must not outlive it, or the grant
            // could never be taken back until the idle reaper stopped them.
            for rec in self.repo.live_for_user(user).await? {
                match self.stop_record(&rec, None).await {
                    Ok(true) => {
                        self.audit_system(&rec, "dbt_session:user_removed_stop", "user removed")
                            .await;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(%user, session = %rec.dto.id, error = %e,
                            "dbt: could not stop a removed user's session");
                        failed += 1;
                    }
                }
            }
            match self
                .provisioner
                .revoke_for_removed_user(user, &catalog, &schema)
                .await
            {
                Ok(Some(n)) => {
                    self.repo.mark_schema_revoked(user, &catalog).await?;
                    done += n;
                }
                // A live session, or the account is active again: not ours to take back now.
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(%user, %catalog, error = %e,
                        "dbt: could not revoke a removed user's personal schema grant");
                    failed += 1;
                }
            }
        }
        Ok((done, failed))
    }

    /// Project delete: remove the working copies of every user of the project. Never fails the
    /// caller; what could not be removed is in the result and the orphan reaper retries it.
    pub async fn delete_project_volumes(&self, workspace: Uuid, project: Uuid) -> VolumeCleanup {
        self.launcher
            .delete_project_volumes(workspace, project)
            .await
    }

    /// Periodic: remove working copies of projects that no longer exist (a delete that could not
    /// clean up, or one made by another replica or an older version). The launcher is listed
    /// BEFORE the projects are checked, so a project created in between is never mistaken for a
    /// gone one. Returns how many projects were cleaned.
    pub async fn reap_orphan_volumes(&self) -> Result<usize> {
        let owners = match self.launcher.volume_owners().await {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(error = %e, "dbt: cannot list working copies");
                return Ok(0);
            }
        };
        let mut n = 0;
        for (ws, project) in owners {
            if self.repo.workspace_of(project).await?.is_some() {
                continue;
            }
            let r = self.launcher.delete_orphan_volumes(ws, project).await;
            for f in &r.failed {
                tracing::warn!(%project, failure = %f, "dbt: orphan working copy not removed");
            }
            if let Some(sink) = self.audit.get() {
                sink.emit(egret_audit::AuditEvent::Mutation {
                    actor: None,
                    impersonator: None,
                    workspace_id: Some(ws),
                    action: "dbt_project:volumes_reaped".into(),
                    resource_type: "dbt_project".into(),
                    resource_id: Some(project.to_string()),
                    detail: serde_json::json!({
                        "actor": "system", "reason": "project no longer exists",
                        "volumes_removed": r.removed, "volumes_failed": r.failed.len(),
                    }),
                });
            }
            n += usize::from(r.removed > 0);
        }
        Ok(n)
    }

    /// Stop sessions idle longer than the configured time and retry stops that did not finish;
    /// returns how many were acted on. A session whose activity arrived after it was selected
    /// is left alone.
    pub async fn reap_idle(&self) -> Result<usize> {
        let now = chrono::Utc::now();
        let idle_before =
            now - chrono::Duration::from_std(self.idle).unwrap_or(chrono::Duration::hours(1));
        let retry_before =
            now - chrono::Duration::from_std(STOP_RETRY).unwrap_or(chrono::Duration::minutes(5));
        let mut n = 0;
        for rec in self.repo.reapable(idle_before, retry_before).await? {
            let stuck = rec.dto.state == S::Stopping;
            if stuck && rec.pod_ref.is_none() {
                // Nothing to stop and no start path is alive to settle it.
                let why = Some("stop did not complete (no pod recorded)");
                if self
                    .repo
                    .transition(rec.dto.id, &[S::Stopping], S::Failed, why)
                    .await?
                {
                    self.audit_system(&rec, "dbt_session:reaper_fail", "stuck stopping")
                        .await;
                    n += 1;
                }
                continue;
            }
            let cutoff = (!stuck).then_some(idle_before);
            match self.stop_record(&rec, cutoff).await {
                Ok(true) => {
                    let reason = if stuck { "stop retry" } else { "idle" };
                    self.audit_system(&rec, "dbt_session:reaper_stop", reason)
                        .await;
                    n += 1;
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, session = %rec.dto.id, "dbt: reaper stop failed")
                }
            }
        }
        // Sessions whose pod certificate is about to end: stop them so the next start gets a
        // fresh one, instead of failing every call once it expires.
        let soon = now + crate::tls::MIN_REMAINING;
        let expiring: Vec<Uuid> = self
            .runtimes()
            .iter()
            .filter(|(_, r)| r.tls_not_after.is_some_and(|t| t < soon))
            .map(|(id, _)| *id)
            .collect();
        for id in expiring {
            let Some(rec) = self.repo.get(id).await? else {
                continue;
            };
            match self.stop_record(&rec, None).await {
                Ok(true) => {
                    self.audit_system(&rec, "dbt_session:reaper_stop", "tls_cert_expiring")
                        .await;
                    n += 1;
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, session = %id, "dbt: reaper stop failed")
                }
            }
        }
        Ok(n)
    }

    /// Startup: sessions of a previous process whose pod this launcher cannot reach again are
    /// failed, not left "ready" with no way to reach them. Returns how many were failed.
    ///
    /// A launcher that survives restarts (Kubernetes) ADOPTS the `ready` sessions: the endpoint
    /// and bearer are rebuilt from the cluster (`adopt`) and the in-memory runtime restored. A
    /// pod that is gone, not ready or has no readable bearer is stopped and its session failed,
    /// like a subprocess. Sessions caught mid-start or mid-stop are failed too.
    ///
    /// Only sessions owned by this process or by a replica that is no longer alive are touched
    /// (`dbt.replicas`), so replicas starting together do not fail each other's sessions. A
    /// subprocess launcher cannot reach another host's sessions, so it stays single-node.
    pub async fn reconcile(&self) -> Result<usize> {
        self.reconcile_dead(true).await
    }

    /// The periodic pass: takes over only sessions whose owner stopped heart-beating (a crashed
    /// or removed replica), never this process's own or a live replica's.
    pub async fn sweep(&self) -> Result<usize> {
        self.reconcile_dead(false).await
    }

    async fn reconcile_dead(&self, include_own: bool) -> Result<usize> {
        let survives = self.launcher.survives_restart();
        let mut n = 0;
        for rec in self.repo.claim_dead(include_own).await? {
            if survives && rec.dto.state == S::Ready {
                if let Some(p) = &rec.pod_ref {
                    match self.launcher.adopt(p).await {
                        Ok(a) => match self.client_for(&a.endpoint, a.tls.as_ref()) {
                            Err(e) => {
                                tracing::warn!(session = %rec.dto.id, error = %e, "dbt: pod not adoptable")
                            }
                            Ok(client) => {
                                self.runtimes().insert(
                                    rec.dto.id,
                                    Runtime {
                                        tls_not_after: a.tls.as_ref().map(|t| t.not_after),
                                        client,
                                        endpoint: a.endpoint,
                                        bearer: a.bearer,
                                        git_endpoint: a.git_endpoint,
                                        git_bearer: a.git_bearer,
                                        pod_ref: p.clone(),
                                        // Not known to be cloned: the first call re-runs /init,
                                        // which is a no-op on an existing working copy.
                                        init: Arc::new(tokio::sync::Mutex::new(false)),
                                        warning: Arc::new(std::sync::Mutex::new(None)),
                                    },
                                );
                                continue;
                            }
                        },
                        Err(e) => {
                            tracing::warn!(session = %rec.dto.id, error = %e, "dbt: pod not adoptable")
                        }
                    }
                }
            }
            if let Some(p) = &rec.pod_ref {
                let _ = self.launcher.stop(p).await;
            }
            self.runtimes().remove(&rec.dto.id);
            let moved = self
                .repo
                .transition(
                    rec.dto.id,
                    &[S::Starting, S::Provisioning, S::Ready, S::Stopping],
                    S::Failed,
                    Some("egret restarted; start the session again"),
                )
                .await?;
            if moved {
                self.audit_system(&rec, "dbt_session:reconcile_fail", "egret restarted")
                    .await;
            }
            n += usize::from(moved);
        }
        Ok(n)
    }

    pub async fn set_defer(
        &self,
        id: Uuid,
        env: Option<Uuid>,
        run: Option<Uuid>,
        at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<()> {
        self.repo.set_defer(id, env, run, at).await
    }

    pub async fn touch(&self, id: Uuid) -> Result<()> {
        self.repo.touch(id).await
    }

    pub async fn record_version(&self, id: Uuid, version: &str) -> Result<()> {
        self.repo.set_version(id, version).await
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

    struct NoopLauncher;

    #[async_trait::async_trait]
    impl DbtSessionLauncher for NoopLauncher {
        async fn launch(
            &self,
            _spec: &LaunchSpec,
        ) -> std::result::Result<crate::launcher::Launched, String> {
            Err("not used in this test".into())
        }

        async fn stop(&self, _pod_ref: &str) -> std::result::Result<(), String> {
            Ok(())
        }

        fn survives_restart(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn poisoned_runtimes_lock_still_reads_cached_runtime() {
        let db = egret_metastore::Db::connect_lazy("postgres://egret:egret@127.0.0.1:1/egret_test")
            .expect("lazy db");
        let manager = SessionManager::new(
            SessionRepo::new(db),
            Arc::new(NoopLauncher),
            Arc::new(ExternallyGrantedProvisioner),
            Duration::from_secs(60),
            Duration::from_secs(5),
        );
        let id = Uuid::new_v4();
        let runtime = Runtime {
            endpoint: "http://127.0.0.1:9000".into(),
            bearer: "bearer".into(),
            git_endpoint: "http://127.0.0.1:9001".into(),
            git_bearer: "git-bearer".into(),
            client: crate::proxy::http_client(),
            tls_not_after: None,
            pod_ref: "pod-1".into(),
            init: Arc::new(tokio::sync::Mutex::new(false)),
            warning: Arc::new(std::sync::Mutex::new(None)),
        };
        manager.runtimes.lock().unwrap().insert(id, runtime);

        poison_while_holding(&manager.runtimes, "poison runtimes");

        let got = manager
            .runtime(id)
            .expect("poisoned cache must still be readable");
        assert_eq!(got.endpoint, "http://127.0.0.1:9000");
    }

    struct AdoptingLauncher {
        result: std::result::Result<crate::launcher::Adopted, String>,
        adopts: std::sync::atomic::AtomicUsize,
        gate: Option<Arc<tokio::sync::Notify>>,
    }

    #[async_trait::async_trait]
    impl DbtSessionLauncher for AdoptingLauncher {
        async fn launch(
            &self,
            _spec: &LaunchSpec,
        ) -> std::result::Result<crate::launcher::Launched, String> {
            Err("not used in this test".into())
        }

        async fn stop(&self, _pod_ref: &str) -> std::result::Result<(), String> {
            Ok(())
        }

        fn survives_restart(&self) -> bool {
            true
        }

        async fn adopt(
            &self,
            _pod_ref: &str,
        ) -> std::result::Result<crate::launcher::Adopted, String> {
            self.adopts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            self.result.clone()
        }
    }

    struct LaunchedLauncher {
        stopped: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl DbtSessionLauncher for LaunchedLauncher {
        async fn launch(
            &self,
            spec: &LaunchSpec,
        ) -> std::result::Result<crate::launcher::Launched, String> {
            Ok(crate::launcher::Launched {
                endpoint: "http://127.0.0.1:9000".into(),
                git_endpoint: "http://127.0.0.1:9001".into(),
                pod_ref: format!("pod-{}", spec.session_id),
                volume_ref: format!("vol-{}", spec.volume_key),
                tls: None,
            })
        }

        async fn stop(&self, pod_ref: &str) -> std::result::Result<(), String> {
            self.stopped.lock().unwrap().push(pod_ref.to_string());
            Ok(())
        }

        fn survives_restart(&self) -> bool {
            false
        }
    }

    struct PanickingProvisioner;

    #[async_trait::async_trait]
    impl PersonalSchemaProvisioner for PanickingProvisioner {
        async fn provision(&self, _req: &ProvisionRequest) -> std::result::Result<(), String> {
            panic!("provisioner exploded");
        }
    }

    fn test_manager(launcher: Arc<dyn DbtSessionLauncher>) -> Arc<SessionManager> {
        let db = egret_metastore::Db::connect_lazy("postgres://egret:egret@127.0.0.1:1/egret_test")
            .expect("lazy db");
        SessionManager::new(
            SessionRepo::new(db),
            launcher,
            Arc::new(ExternallyGrantedProvisioner),
            Duration::from_secs(60),
            Duration::from_secs(5),
        )
    }

    /// A manager whose database calls fail fast instead of retrying for the pool timeout.
    fn test_manager_with_fast_db(launcher: Arc<dyn DbtSessionLauncher>) -> Arc<SessionManager> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(1))
            .connect_lazy("postgres://egret:egret@127.0.0.1:1/egret_test")
            .expect("lazy db");
        SessionManager::new(
            SessionRepo::new(egret_metastore::Db { pool }),
            launcher,
            Arc::new(ExternallyGrantedProvisioner),
            Duration::from_secs(60),
            Duration::from_secs(5),
        )
    }

    fn adopted(pod: &str) -> crate::launcher::Adopted {
        crate::launcher::Adopted {
            endpoint: format!("http://{pod}:9000"),
            bearer: "bearer".into(),
            git_endpoint: "http://127.0.0.1:9001".into(),
            git_bearer: "git-bearer".into(),
            tls: None,
        }
    }

    #[tokio::test]
    async fn poisoned_adopting_lock_still_adopts_and_caches_runtime() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let launcher = Arc::new(AdoptingLauncher {
                result: Ok(adopted("pod-1")),
                adopts: Default::default(),
                gate: None,
            });
            let manager = test_manager(launcher.clone());
            let id = Uuid::new_v4();

            poison_while_holding(&manager.adopting, "poison adopting");

            let got = manager
                .runtime_or_adopt(id, Some("pod-1"))
                .await
                .expect("poisoned adopting map must not break adoption");
            assert_eq!(got.endpoint, "http://pod-1:9000");
            assert_eq!(got.bearer, "bearer");
            assert_eq!(got.pod_ref, "pod-1");
            assert!(manager.runtime(id).is_some());
            assert_eq!(launcher.adopts.load(std::sync::atomic::Ordering::SeqCst), 1);

            let again = manager
                .runtime_or_adopt(id, Some("pod-1"))
                .await
                .expect("cached runtime");
            assert_eq!(again.endpoint, "http://pod-1:9000");
            assert_eq!(launcher.adopts.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await
        .expect("poisoned adopting lock test hung");
    }

    #[tokio::test]
    async fn poisoned_adopting_lock_propagates_adopt_failure_and_backs_off() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let launcher = Arc::new(AdoptingLauncher {
                result: Err("pod is gone".into()),
                adopts: Default::default(),
                gate: None,
            });
            let manager = test_manager(launcher.clone());
            let id = Uuid::new_v4();

            poison_while_holding(&manager.adopting, "poison adopting");

            assert!(manager.runtime_or_adopt(id, Some("pod-1")).await.is_none());
            assert!(manager.runtime(id).is_none());
            assert_eq!(launcher.adopts.load(std::sync::atomic::Ordering::SeqCst), 1);

            // The failed adopt is remembered in its slot even though the map was poisoned:
            // the next call answers None without asking the launcher again.
            assert!(manager.runtime_or_adopt(id, Some("pod-1")).await.is_none());
            assert_eq!(launcher.adopts.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await
        .expect("poisoned adopting failure test hung");
    }

    #[tokio::test]
    async fn poisoned_pod_cell_lock_still_records_the_launched_pod_in_bring_up() {
        let launcher = Arc::new(LaunchedLauncher {
            stopped: Mutex::new(Vec::new()),
        });
        let manager = test_manager_with_fast_db(launcher.clone());
        let id = Uuid::new_v4();
        let now = chrono::Utc::now();
        let rec = SessionRecord {
            user_id: Uuid::new_v4(),
            pod_ref: None,
            dto: DbtSessionDto {
                id,
                project_id: Uuid::new_v4(),
                state: S::Starting,
                branch: None,
                personal_schema: Some("dbt_user_abcdef".into()),
                dbt_version: None,
                error: None,
                warning: None,
                started_at: now,
                last_activity_at: now,
                git: None,
                defer: None,
            },
        };
        let req = ProvisionRequest {
            workspace_id: Uuid::new_v4(),
            user_id: rec.user_id,
            engine_database_id: Uuid::new_v4(),
            catalog: "catalog".into(),
            schema: "dbt_user_abcdef".into(),
        };
        let pod_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(Some("old-pod".into())));
        poison_while_holding(&pod_cell, "poison pod_cell");

        manager
            .bring_up(
                rec,
                "ws-project-user".into(),
                req,
                Arc::clone(&pod_cell),
                "1.10".into(),
            )
            .await;

        // bring_up overwrote the poisoned cell with the newly launched pod, then failed to
        // record it in the (unavailable) database and stopped it.
        let pod = pod_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(pod.as_deref(), Some(format!("pod-{id}").as_str()));
        assert_eq!(*launcher.stopped.lock().unwrap(), vec![format!("pod-{id}")]);
    }

    #[tokio::test]
    async fn start_watcher_recovers_from_a_poisoned_pod_cell_and_stops_the_pod() {
        let url = egret_test_db::url()
            .await
            .expect("test database (DATABASE_URL)");
        let db = egret_metastore::Db::connect(&url, 5)
            .await
            .expect("connect");
        let tag = Uuid::new_v4().simple().to_string();
        let owner = egret_auth::users::UserRepo::new(db.clone())
            .insert_local(&format!("poison-owner-{tag}@egret.test"), "Owner", "x")
            .await
            .expect("owner");
        let ws = egret_workspace::workspaces::WorkspaceRepo::new(db.clone())
            .create(&format!("poison{tag}"), "poison", owner)
            .await
            .expect("ws")
            .id;
        let email = format!("poison-user-{tag}@egret.test");
        let user = egret_auth::users::UserRepo::new(db.clone())
            .insert_local(&email, "User", "x")
            .await
            .expect("user");
        let database_id: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
             VALUES ($1, 'trino', '127.0.0.1', 8080, $2) RETURNING id",
        )
        .bind(format!("poison-db-{tag}"))
        .bind(ws.0)
        .fetch_one(&db.pool)
        .await
        .expect("database row");
        let project = crate::store::ProjectRepo::new(db.clone())
            .insert(
                ws.0,
                user.0,
                &crate::store::NewProject {
                    name: "Poison".into(),
                    repo_url: "https://git.example.test/poison.git".into(),
                    default_branch: "main".into(),
                    subdirectory: String::new(),
                    dags_folder: "dags".into(),
                    git_secret_id: None,
                    engine_database_id: database_id,
                    dev_catalog: "dbt_dev".into(),
                    dbt_version: "1.10".into(),
                },
            )
            .await
            .expect("project");

        let launcher = Arc::new(LaunchedLauncher {
            stopped: Mutex::new(Vec::new()),
        });
        let manager = SessionManager::new(
            SessionRepo::new(db.clone()),
            launcher.clone(),
            Arc::new(PanickingProvisioner),
            Duration::from_secs(60),
            Duration::from_secs(5),
        );
        manager
            .poison_pod_cell
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let started = manager
            .start(ws.0, &project, user.0, &email)
            .await
            .expect("start the session");
        assert_eq!(started.state, S::Starting);

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state: String =
                    sqlx::query_scalar("SELECT state FROM dbt.sessions WHERE id=$1")
                        .bind(started.id)
                        .fetch_one(&db.pool)
                        .await
                        .expect("session row");
                if state == "failed" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the start watcher must settle the session after bring_up panicked");

        assert_eq!(
            *launcher.stopped.lock().unwrap(),
            vec![format!("pod-{}", started.id)]
        );
        let error: Option<String> =
            sqlx::query_scalar("SELECT error FROM dbt.sessions WHERE id=$1")
                .bind(started.id)
                .fetch_one(&db.pool)
                .await
                .expect("session error");
        assert_eq!(
            error.as_deref(),
            Some("internal error while starting the session")
        );
    }

    #[tokio::test]
    async fn poisoned_adopting_lock_serialises_concurrent_requests_for_one_slot() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let gate = Arc::new(tokio::sync::Notify::new());
            let launcher = Arc::new(AdoptingLauncher {
                result: Ok(adopted("pod-1")),
                adopts: Default::default(),
                gate: Some(Arc::clone(&gate)),
            });
            let manager = test_manager(launcher.clone());
            let id = Uuid::new_v4();
            poison_while_holding(&manager.adopting, "poison adopting");

            let first = {
                let manager = Arc::clone(&manager);
                tokio::spawn(async move { manager.runtime_or_adopt(id, Some("pod-1")).await })
            };
            while launcher.adopts.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            let second = {
                let manager = Arc::clone(&manager);
                tokio::spawn(async move { manager.runtime_or_adopt(id, Some("pod-1")).await })
            };
            let mut both_waiting = false;
            for _ in 0..100 {
                let count = manager
                    .adopting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id)
                    .map(Arc::strong_count)
                    .unwrap_or(0);
                if count >= 3 {
                    both_waiting = true;
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(both_waiting, "both requests must wait on the same slot");
            assert_eq!(launcher.adopts.load(std::sync::atomic::Ordering::SeqCst), 1);
            gate.notify_one();
            let a = first
                .await
                .expect("first task")
                .expect("first request adopts the pod");
            let b = second
                .await
                .expect("second task")
                .expect("second request reuses the adopted runtime");
            assert_eq!(a.endpoint, "http://pod-1:9000");
            assert_eq!(b.endpoint, "http://pod-1:9000");
            assert_eq!(launcher.adopts.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await
        .expect("poisoned adopting serialisation test hung");
    }

    #[test]
    fn schema_names_are_trino_safe() {
        assert_eq!(schema_base("Alice@x.io"), "dbt_alice");
        assert_eq!(schema_base("a.b-c+d@x.io"), "dbt_a_b_c_d");
        assert_eq!(schema_base("..@x"), "dbt_user");
        assert_eq!(schema_base("ünï@x"), "dbt_n");
    }

    #[test]
    fn stored_errors_carry_no_secrets_and_one_line() {
        let e = safe_error(
            "pull https://bob:hunter22@git.example.test/x failed\nsecond line tok-abcdef",
            &["tok-abcdef"],
        );
        assert_eq!(e, "pull https://***@git.example.test/x failed");
        let e = safe_error("bad tok-abcdef here", &["tok-abcdef"]);
        assert_eq!(e, "bad *** here");
        assert!(safe_error(&"x".repeat(1000), &[]).chars().count() <= 301);
    }

    #[test]
    fn the_schema_name_always_carries_a_user_hash_suffix() {
        let u = Uuid::new_v4();
        let c = schema_candidates("Alice@x.io", u);
        assert_eq!(c.len(), 1, "one deterministic name, no readable fallback");
        let suffix = &c[0]["dbt_alice_".len()..];
        assert!(c[0].starts_with("dbt_alice_"));
        assert_eq!(suffix.len(), 6);
        assert!(suffix.chars().all(|ch| matches!(ch, '0'..='9' | 'a'..='f')));
        // Deterministic for the same user.
        assert_eq!(c, schema_candidates("Alice@x.io", u));
    }

    #[test]
    fn two_users_with_one_local_part_get_different_names() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert_ne!(
            schema_candidates("analytics@a.io", a),
            schema_candidates("analytics@b.io", b)
        );
    }

    #[test]
    fn a_user_named_like_a_shared_schema_never_gets_that_schema() {
        let c = schema_candidates("analytics@x.io", Uuid::new_v4());
        assert_ne!(c[0], "dbt_analytics");
        assert!(c[0].starts_with("dbt_analytics_"));
    }

    #[test]
    fn a_long_local_part_is_cut_to_the_identifier_limit() {
        let long = format!("{}@x.io", "a".repeat(200));
        let name = &schema_candidates(&long, Uuid::new_v4())[0];
        assert!(name.len() <= MAX_SCHEMA_LEN, "{} chars", name.len());
        // The suffix survives the cut.
        assert_eq!(name.rsplit('_').next().unwrap().len(), 6);
    }
}
