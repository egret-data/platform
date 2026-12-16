//! Starting and stopping the per-(user, project) session server.
//!
//! [`DbtSessionLauncher`] is the seam; [`SubprocessDbtLauncher`] (host directory, dev and tests)
//! is the first implementation, the Kubernetes one (PVC per (user, project), not owned by the
//! Pod) follows in P1a-5. The bearer is passed to the server in its environment, never in argv.
//!
//! The subprocess launcher is **dev only**: it runs the server on the host, it does not grant the
//! personal schema (egret starts it only with `dbt.allow_dev_provisioner = true`, which pairs it
//! with the no-op [`crate::ExternallyGrantedProvisioner`]), and its children are lost when egret
//! restarts (startup reconcile fails their sessions; it assumes one egret process).

use async_trait::async_trait;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::process::{Child, Command};
use uuid::Uuid;

/// What a launcher needs to start one session.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub session_id: Uuid,
    /// Stable per (workspace, project, user): names the working copy so it outlives the pod.
    pub volume_key: String,
    /// Per-session secret the server requires on every request.
    pub bearer: String,
    /// Secret of the git sidecar (#1002): held by egret and the sidecar container only, never
    /// by the session server container.
    pub git_bearer: String,
    /// The pod's certificate, key and trust bundle when `dbt.pod.tls` is on (#961): the pod then
    /// serves TLS and requires egret's client certificate. `None` = plain HTTP, as before.
    pub tls: Option<crate::tls::PodTls>,
    /// The project's dbt minor. The Kubernetes launcher starts the image built for it
    /// (`dbt.pod.image_1_11` / `image_1_12`); the subprocess launcher runs 1.10 only.
    pub dbt_version: String,
}

#[derive(Debug, Clone)]
pub struct Launched {
    /// Base URL egret reaches the session server on.
    pub endpoint: String,
    /// Base URL egret reaches the git sidecar on (registers credential grants there).
    pub git_endpoint: String,
    pub pod_ref: String,
    pub volume_ref: String,
    /// Set when the pod serves TLS: the certified host name and the address it is reached on.
    /// The endpoints above then use `https://<host>:<port>`.
    pub tls: Option<crate::tls::TlsRoute>,
}

/// A pod found again after an egret restart: how to reach it again.
#[derive(Debug, Clone)]
pub struct Adopted {
    pub endpoint: String,
    pub bearer: String,
    pub git_endpoint: String,
    pub git_bearer: String,
    /// As `Launched::tls`, read back from the cluster. `None` = a plain-HTTP pod.
    pub tls: Option<crate::tls::TlsRoute>,
}

#[async_trait]
pub trait DbtSessionLauncher: Send + Sync {
    async fn launch(&self, spec: &LaunchSpec) -> Result<Launched, String>;
    /// Stop the pod; the working copy stays. Idempotent.
    async fn stop(&self, pod_ref: &str) -> Result<(), String>;
    /// Whether a pod started by a previous egret process is still reachable after a restart.
    /// `false` for the subprocess launcher: its children are not adopted.
    fn survives_restart(&self) -> bool;
    /// After a restart: rebuild the endpoint and bearer of a pod this launcher started earlier,
    /// or `Err` when it is gone, not ready, or its bearer cannot be read (the caller then stops
    /// it and fails the session). Only called when `survives_restart()` is true.
    async fn adopt(&self, _pod_ref: &str) -> Result<Adopted, String> {
        Err("this launcher cannot adopt a pod".into())
    }
    /// Delete every working copy of one project (all users), after its sessions are stopped.
    /// Only what this launcher created for exactly this (workspace, project) is removed.
    /// Best effort and idempotent: failures are reported, never raised, so a project delete is
    /// not blocked by them (the orphan reaper retries).
    async fn delete_project_volumes(&self, _workspace: Uuid, _project: Uuid) -> VolumeCleanup {
        VolumeCleanup::default()
    }
    /// The orphan reaper's removal: like `delete_project_volumes` but restricted to what this
    /// install provably made (another install sharing the storage, or a volume of unknown origin,
    /// is left alone). Defaults to `delete_project_volumes` for launchers whose storage is private.
    async fn delete_orphan_volumes(&self, workspace: Uuid, project: Uuid) -> VolumeCleanup {
        self.delete_project_volumes(workspace, project).await
    }
    /// The (workspace, project) of every working copy this install made and the reaper may remove
    /// (not ones already being deleted), for the orphan reaper.
    async fn volume_owners(&self) -> Result<Vec<(Uuid, Uuid)>, String> {
        Ok(Vec::new())
    }
}

/// What a working-copy cleanup did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VolumeCleanup {
    pub removed: usize,
    /// One short line per working copy that could not be removed.
    pub failed: Vec<String>,
}

/// `(workspace, project, user)` of a volume key `<ws>-<project>-<user>` (simple UUIDs), or `None`
/// for anything else.
pub fn parse_volume_key(key: &str) -> Option<(Uuid, Uuid, Uuid)> {
    let mut it = key.split('-');
    let (w, p, u) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || [w, p, u].iter().any(|x| x.len() != 32) {
        return None;
    }
    Some((
        Uuid::try_parse(w).ok()?,
        Uuid::try_parse(p).ok()?,
        Uuid::try_parse(u).ok()?,
    ))
}

const STOP_GRACE: Duration = Duration::from_secs(2);

pub struct SubprocessDbtLauncher {
    command: Vec<String>,
    data_dir: PathBuf,
    start_timeout: Duration,
    children: Mutex<HashMap<String, Child>>,
    /// The git sidecar of each session (same command, `EGRET_DBT_ROLE=gitd`). Dev only: it runs
    /// as the same uid as the session server, so it does not isolate the credential.
    git_children: Mutex<HashMap<String, Child>>,
}

impl SubprocessDbtLauncher {
    pub fn new(command: Vec<String>, data_dir: PathBuf, start_timeout: Duration) -> Self {
        Self {
            command,
            data_dir,
            start_timeout,
            children: Mutex::new(HashMap::new()),
            git_children: Mutex::new(HashMap::new()),
        }
    }
}

/// Give a child's process group a chance to run its shutdown and cleanup handlers, then kill it.
async fn stop_child(mut child: Child) {
    let pid = child.id();
    crate::git::term_group(pid);
    if tokio::time::timeout(STOP_GRACE, child.wait())
        .await
        .is_err()
    {
        crate::git::kill_group(pid);
        let _ = child.kill().await;
        let _ = child.wait().await;
    } else {
        // The leader may be gone while a member of its process group ignored SIGTERM.
        crate::git::kill_group(pid);
    }
}

impl SubprocessDbtLauncher {
    async fn stop_git(&self, key: &str) {
        let child = self.git_children.lock().unwrap().remove(key);
        if let Some(c) = child {
            stop_child(c).await;
        }
        cleanup_git_files(key);
    }

    async fn stop_recorded_group(&self, pid: u32) {
        crate::git::term_group(Some(pid));
        let deadline = tokio::time::Instant::now() + STOP_GRACE;
        while tokio::time::Instant::now() < deadline {
            if !self.is_our_group_leader(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if self.is_our_group_leader(pid) {
            crate::git::kill_group(Some(pid));
        }
    }

    fn is_our_group_leader(&self, pid: u32) -> bool {
        let ps = |field: &str| {
            std::process::Command::new("ps")
                .args(["-o", field, "-p", &pid.to_string()])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        if ps("stat=").is_some_and(|s| s.starts_with('Z')) {
            return false;
        }
        let leader = ps("pgid=").is_some_and(|g| g == pid.to_string());
        let ours = ps("command=").is_some_and(|cmd| command_matches(&self.command, &cmd));
        leader && ours
    }
}

/// Whether a `ps` command line is our launch command. The program name is not enough: a shim
/// (macOS `python3`, a wrapper script) re-execs the real binary under another name, so the line
/// no longer contains it. The arguments survive the re-exec, so they count too.
fn command_matches(command: &[String], ps_cmd: &str) -> bool {
    let ps_cmd = ps_cmd.to_lowercase();
    let Some(first) = command.first() else {
        return false;
    };
    let program = std::path::Path::new(first)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| first.clone());
    if ps_cmd.contains(&program.to_lowercase()) {
        return true;
    }
    let args = command[1..].join(" ").to_lowercase();
    !args.is_empty() && ps_cmd.contains(&args)
}

/// The last lines of a server's stderr as `: <tail>`, secrets replaced, or nothing.
fn stderr_tail(file: &std::path::Path, secrets: &[&str]) -> String {
    const KEEP_BYTES: usize = 2048;
    let Ok(raw) = std::fs::read(file) else {
        return String::new();
    };
    let start = raw.len().saturating_sub(KEEP_BYTES);
    let mut text = String::from_utf8_lossy(&raw[start..]).into_owned();
    for s in secrets.iter().filter(|s| s.len() >= 4) {
        text = text.replace(s, "***");
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(5)..].join(" | ");
    if tail.is_empty() {
        String::new()
    } else {
        format!(": {tail}")
    }
}

/// Only characters that cannot climb out of `data_dir`.
fn safe_key(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Remove the git sidecar's per-session socket, mirror root and state root from the temp
/// directory. Missing paths (already gone, or a stop repeated after an egret restart) are fine.
fn cleanup_git_files(key: &str) {
    let id = match Uuid::parse_str(key) {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!(%key, error = %e, "skipping gitd temp cleanup: invalid session id");
            return;
        }
    };
    let tmp = std::env::temp_dir();
    let sock = tmp.join(format!("egret-gitd-{}.sock", id.simple()));
    let mirror = tmp.join(format!("egret-gitd-{}.mirror", id.simple()));
    let state = tmp.join(format!("egret-gitd-{}.state", id.simple()));
    let _ = std::fs::remove_file(sock);
    let _ = std::fs::remove_dir_all(mirror);
    let _ = std::fs::remove_dir_all(state);
}

/// Create (or reuse) the private state root of one git sidecar; never follows a symlink.
fn create_private_dir(path: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let mut b = std::fs::DirBuilder::new();
    b.mode(0o700);
    match b.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let m = std::fs::symlink_metadata(path)
                .map_err(|e| format!("cannot inspect git sidecar state dir: {e}"))?;
            if !m.is_dir() || m.file_type().is_symlink() {
                return Err("git sidecar state path is not a plain directory".into());
            }
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("cannot protect git sidecar state dir: {e}"))
        }
        Err(e) => Err(format!("cannot create git sidecar state dir: {e}")),
    }
}

/// Dev only: the files a local session server reads its certificate from. The directory is
/// private to egret's user and the key file is `0600`; they are rewritten at every start.
fn write_tls_files(
    data_dir: &std::path::Path,
    volume_key: &str,
    t: &crate::tls::PodTls,
) -> Result<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf), String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let d = data_dir.join(format!("{volume_key}.tls"));
    std::fs::create_dir_all(&d).map_err(|e| format!("cannot create tls dir: {e}"))?;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("cannot protect tls dir: {e}"))?;
    let put = |name: &str, body: &str| -> Result<std::path::PathBuf, String> {
        use std::io::Write;
        let p = d.join(name);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&p)
            .map_err(|e| format!("cannot write {name}: {e}"))?;
        f.write_all(body.as_bytes())
            .map_err(|e| format!("cannot write {name}: {e}"))?;
        Ok(p)
    };
    Ok((
        put("cert.pem", &t.cert_pem)?,
        put("key.pem", &t.key_pem)?,
        put("ca.pem", &t.ca_pem)?,
    ))
}

#[async_trait]
impl DbtSessionLauncher for SubprocessDbtLauncher {
    async fn launch(&self, spec: &LaunchSpec) -> Result<Launched, String> {
        if !safe_key(&spec.volume_key) {
            return Err("invalid volume key".into());
        }
        if spec.dbt_version != crate::validate::DEFAULT_DBT_VERSION {
            return Err(format!(
                "dbt_version_unavailable: dbt version {} has no image for the subprocess launcher \
                 (dbt.launcher = \"subprocess\" runs {} only)",
                spec.dbt_version,
                crate::validate::DEFAULT_DBT_VERSION
            ));
        }
        let (program, args) = self
            .command
            .split_first()
            .ok_or_else(|| "dbt.command is empty".to_string())?;
        let dir = self.data_dir.join(&spec.volume_key);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create working dir: {e}"))?;
        // The server binds the port itself (port 0) and reports it in this file, so the bearer
        // can only ever reach the process we started, never a stranger that grabbed a port
        // between "reserve" and "bind".
        let port_file = self.data_dir.join(format!("{}.port", spec.volume_key));
        let _ = std::fs::remove_file(&port_file);
        // The git sidecar first: the server needs its socket. Same command, other role.
        let git_port_file = self.data_dir.join(format!("{}.gitport", spec.volume_key));
        let _ = std::fs::remove_file(&git_port_file);
        let sock =
            std::env::temp_dir().join(format!("egret-gitd-{}.sock", spec.session_id.simple()));
        // The sidecar's mirrors, which the server reads (a path in dev, a read-only mount in a pod).
        let mirror =
            std::env::temp_dir().join(format!("egret-gitd-{}.mirror", spec.session_id.simple()));
        // Fixed per-session state root: gitd's TemporaryDirectory lives under this TMPDIR, so
        // stop() can remove it even when the sidecar had to be killed.
        let state =
            std::env::temp_dir().join(format!("egret-gitd-{}.state", spec.session_id.simple()));
        let key = spec.session_id.to_string();
        let tls_files = match &spec.tls {
            Some(t) => Some(write_tls_files(&self.data_dir, &key, t)?),
            None => None,
        };
        create_private_dir(&state)?;
        let mut gcmd = Command::new(program);
        gcmd.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &dir)
            .env("EGRET_DBT_ROLE", "gitd")
            .env("EGRET_GIT_TOKEN", &spec.git_bearer)
            .env("EGRET_GITD_PORT", "0")
            .env("EGRET_GITD_HOST", "127.0.0.1")
            .env("EGRET_GITD_PORT_FILE", &git_port_file)
            .env("EGRET_GITD_SOCKET", &sock)
            .env("EGRET_GITD_MIRROR", &mirror)
            .env("TMPDIR", &state)
            .env("EGRET_DBT_WORKSPACE", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some((c, k, a)) = &tls_files {
            gcmd.env("EGRET_DBT_TLS_CERT", c)
                .env("EGRET_DBT_TLS_KEY", k)
                .env("EGRET_DBT_TLS_CA", a);
        }
        #[cfg(unix)]
        gcmd.process_group(0);
        let gchild = match gcmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                cleanup_git_files(&key);
                return Err(format!("cannot start git sidecar: {e}"));
            }
        };
        self.git_children
            .lock()
            .unwrap()
            .insert(key.clone(), gchild);
        // The server's stderr goes to a file in its own directory, so a start failure can say
        // why (the tail, redacted) instead of only "exit status: 1".
        let err_file = self.data_dir.join(format!("{}.err", spec.volume_key));
        let stderr = std::fs::File::create(&err_file)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &dir)
            .env("EGRET_DBT_PORT", "0")
            .env("EGRET_DBT_PORT_FILE", &port_file)
            .env("EGRET_DBT_HOST", "127.0.0.1")
            .env("EGRET_DBT_TOKEN", &spec.bearer)
            .env("EGRET_DBT_WORKSPACE", &dir)
            .env("EGRET_GITD_SOCKET", &sock)
            .env("EGRET_GITD_MIRROR", &mirror)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .kill_on_drop(true);
        if let Some((c, k, a)) = &tls_files {
            cmd.env("EGRET_DBT_TLS_CERT", c)
                .env("EGRET_DBT_TLS_KEY", k)
                .env("EGRET_DBT_TLS_CA", a);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.stop_git(&key).await;
                return Err(format!("cannot start session server: {e}"));
            }
        };
        let pod_ref = format!("{key}|{}", child.id().unwrap_or(0));
        self.children.lock().unwrap().insert(key.clone(), child);

        let deadline = tokio::time::Instant::now() + self.start_timeout;
        loop {
            let port = std::fs::read_to_string(&port_file)
                .ok()
                .and_then(|t| t.trim().parse::<u16>().ok());
            let git_port = std::fs::read_to_string(&git_port_file)
                .ok()
                .and_then(|t| t.trim().parse::<u16>().ok());
            if let (Some(port), Some(git_port)) = (port, git_port) {
                if tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .is_ok()
                {
                    let (endpoint, git_endpoint, tls) = match &spec.tls {
                        Some(t) => (
                            crate::tls::url(&t.host, port),
                            crate::tls::url(&t.host, git_port),
                            Some(crate::tls::TlsRoute {
                                host: t.host.clone(),
                                ip: std::net::Ipv4Addr::LOCALHOST.into(),
                                not_after: t.not_after,
                            }),
                        ),
                        None => (
                            format!("http://127.0.0.1:{port}"),
                            format!("http://127.0.0.1:{git_port}"),
                            None,
                        ),
                    };
                    return Ok(Launched {
                        endpoint,
                        git_endpoint,
                        pod_ref,
                        volume_ref: dir.display().to_string(),
                        tls,
                    });
                }
            }
            let exited = {
                let mut g = self.children.lock().unwrap();
                g.get_mut(&key).and_then(|c| c.try_wait().ok().flatten())
            };
            if let Some(status) = exited {
                self.children.lock().unwrap().remove(&key);
                let _ = self.stop(&pod_ref).await;
                return Err(format!(
                    "session server exited at start ({status}){}",
                    stderr_tail(&err_file, &[&spec.bearer, &spec.git_bearer])
                ));
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = self.stop(&pod_ref).await;
                return Err(format!(
                    "session server did not listen within {}s{}",
                    self.start_timeout.as_secs(),
                    stderr_tail(&err_file, &[&spec.bearer, &spec.git_bearer])
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn stop(&self, pod_ref: &str) -> Result<(), String> {
        let (key, pid) = pod_ref.split_once('|').unwrap_or((pod_ref, ""));
        self.stop_git(key).await;
        // The private key written for this pod (mTLS, dev) goes with the pod.
        if safe_key(key) {
            let _ = std::fs::remove_dir_all(self.data_dir.join(format!("{key}.tls")));
        }
        let child = self.children.lock().unwrap().remove(key);
        if let Some(c) = child {
            stop_child(c).await;
        } else if let Ok(pid) = pid.parse::<u32>() {
            // Not ours in memory (egret restarted, or the entry was lost): fall back to the pid
            // recorded in the pod ref, but only if it is still a process-group leader running
            // our command, so a recycled pid is not killed.
            if pid > 1 && self.is_our_group_leader(pid) {
                self.stop_recorded_group(pid).await;
            }
        }
        Ok(())
    }

    fn survives_restart(&self) -> bool {
        false
    }

    async fn delete_project_volumes(&self, workspace: Uuid, project: Uuid) -> VolumeCleanup {
        let mut out = VolumeCleanup::default();
        for (key, (w, p, _)) in self.volume_dirs() {
            if w != workspace || p != project {
                continue;
            }
            let dir = self.data_dir.join(&key);
            // A symlink (or anything but a plain directory) is never followed or removed.
            let plain = std::fs::symlink_metadata(&dir)
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(false);
            if !plain {
                out.failed.push(format!("{key}: not a plain directory"));
                continue;
            }
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => out.removed += 1,
                Err(e) => out.failed.push(format!("{key}: {e}")),
            }
            let _ = std::fs::remove_file(self.data_dir.join(format!("{key}.port")));
        }
        out
    }

    async fn volume_owners(&self) -> Result<Vec<(Uuid, Uuid)>, String> {
        let mut v: Vec<(Uuid, Uuid)> = self
            .volume_dirs()
            .into_iter()
            .map(|(_, (w, p, _))| (w, p))
            .collect();
        v.sort();
        v.dedup();
        Ok(v)
    }
}

impl SubprocessDbtLauncher {
    /// Entries of `data_dir` named like a volume key. Names come from the directory listing and
    /// must parse as three UUIDs, so nothing here can point outside `data_dir`.
    fn volume_dirs(&self) -> Vec<(String, (Uuid, Uuid, Uuid))> {
        let Ok(rd) = std::fs::read_dir(&self.data_dir) else {
            return Vec::new();
        };
        rd.flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let ids = parse_volume_key(&name)?;
                Some((name, ids))
            })
            .collect()
    }
}

/// Grants the user the personal schema on the engine and returns once the grant is effective.
/// `RangerProvisioner` is the real one (perm grant plus policy-refresh wait);
/// `ExternallyGrantedProvisioner` is the dev opt-out.
#[async_trait]
pub trait PersonalSchemaProvisioner: Send + Sync {
    async fn provision(&self, req: &ProvisionRequest) -> Result<(), String>;

    /// Withdraws the grant `provision` made for this user on this schema, recompiles, and says
    /// whether a grant was actually removed. Idempotent. The default does nothing: the dev
    /// opt-out never granted anything, so it has nothing to take back.
    async fn revoke(&self, _req: &ProvisionRequest) -> Result<bool, String> {
        Ok(false)
    }

    /// Takes back the personal-schema grant of a user who no longer exists or is no longer
    /// active, wherever that schema was granted (every engine serving the catalog). `Some(n)`:
    /// `n` grants removed (0 when there was nothing of dbt's to remove); `None`: not done, try
    /// again later (the user has a live session on it, or is active again). Idempotent. The
    /// default does nothing: the dev opt-out never granted anything.
    async fn revoke_for_removed_user(
        &self,
        _user: Uuid,
        _catalog: &str,
        _schema: &str,
    ) -> Result<Option<usize>, String> {
        Ok(Some(0))
    }
}

#[derive(Debug, Clone)]
pub struct ProvisionRequest {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub engine_database_id: Uuid,
    pub catalog: String,
    pub schema: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_keys_cannot_climb_out() {
        assert!(safe_key("a1-b2_c3"));
        for bad in ["", "../x", "a/b", "a b", ".."] {
            assert!(!safe_key(bad), "{bad}");
        }
    }

    /// A real child: it gets the port and bearer from its environment (never argv), is reachable,
    /// and `stop` takes the whole process group down.
    #[tokio::test]
    async fn subprocess_launch_passes_env_and_stop_kills_the_group() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 missing; skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("egret-dbt-l-{}", Uuid::new_v4().simple()));
        // Binds port 0, reports it in EGRET_DBT_PORT_FILE, writes the token it was given into its working dir, and
        // forks a sleeper so the group kill has something to prove.
        let script = "import os,socket,subprocess,time\n\
            w=os.environ['EGRET_DBT_WORKSPACE']\n\
            if os.environ.get('EGRET_DBT_ROLE')=='gitd':\n\
            \x20open(w+'/git-seen','w').write(os.environ['EGRET_GIT_TOKEN']+'|'+os.environ.get('EGRET_DBT_TOKEN','none'))\n\
            \x20s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            \x20open(os.environ['EGRET_GITD_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            \x20time.sleep(300)\n\
            open(w+'/seen','w').write(os.environ['EGRET_DBT_TOKEN']+'|'+os.environ.get('EGRET_GIT_TOKEN','none')+'|'+os.environ['EGRET_GITD_SOCKET'])\n\
            p=subprocess.Popen(['sleep','300'])\n\
            open(os.environ['EGRET_DBT_WORKSPACE']+'/child','w').write(str(p.pid))\n\
            s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            open(os.environ['EGRET_DBT_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            time.sleep(300)";
        let l = SubprocessDbtLauncher::new(
            vec!["python3".into(), "-c".into(), script.into()],
            dir.clone(),
            Duration::from_secs(20),
        );
        let spec = LaunchSpec {
            session_id: Uuid::new_v4(),
            volume_key: "ws-proj-user".into(),
            bearer: "tok-123".into(),
            git_bearer: "git-456".into(),
            tls: None,
            dbt_version: "1.10".into(),
        };
        let got = l.launch(&spec).await.expect("launch");
        let wd = dir.join("ws-proj-user");
        // Each process gets only its own secret.
        let seen = std::fs::read_to_string(wd.join("seen")).unwrap();
        assert!(seen.starts_with("tok-123|none|"), "{seen}");
        assert_eq!(
            std::fs::read_to_string(wd.join("git-seen")).unwrap(),
            "git-456|none"
        );
        assert!(got.endpoint.starts_with("http://127.0.0.1:"));
        assert!(got.git_endpoint.starts_with("http://127.0.0.1:"));
        assert_ne!(got.endpoint, got.git_endpoint);
        let child: i32 = std::fs::read_to_string(wd.join("child"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(alive(child), "the grandchild runs");

        l.stop(&got.pod_ref).await.unwrap();
        l.stop(&got.pod_ref).await.unwrap(); // idempotent
        for _ in 0..40 {
            if !alive(child) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!alive(child), "the group kill reached the grandchild");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Stopping a session removes the git sidecar's socket and mirror root from temp_dir, and
    /// a repeated stop (or a stop after an egret restart) tolerates them already being gone.
    #[tokio::test]
    async fn stop_removes_the_git_sidecar_socket_and_mirror() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 missing; skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("egret-dbt-l-{}", Uuid::new_v4().simple()));
        let script = "import os,signal,socket,time\n\
            if os.environ.get('EGRET_DBT_ROLE')=='gitd':\n\
            \x20signal.signal(signal.SIGTERM, lambda s,f: (open(os.environ['EGRET_DBT_WORKSPACE']+'/term-seen','w').write('y'), os._exit(0)))\n\
            \x20os.makedirs(os.environ['EGRET_GITD_MIRROR'], exist_ok=True)\n\
            \x20open(os.environ['EGRET_GITD_MIRROR']+'/marker','w').write('x')\n\
            \x20os.makedirs(os.environ['TMPDIR']+'/egret-gitd-state', exist_ok=True)\n\
            \x20open(os.environ['TMPDIR']+'/egret-gitd-state/marker','w').write('state')\n\
            \x20open(os.environ['EGRET_GITD_SOCKET'],'w').write('sock')\n\
            \x20s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            \x20open(os.environ['EGRET_GITD_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            \x20time.sleep(300)\n\
            s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            open(os.environ['EGRET_DBT_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            time.sleep(300)";
        let l = SubprocessDbtLauncher::new(
            vec!["python3".into(), "-c".into(), script.into()],
            dir.clone(),
            Duration::from_secs(20),
        );
        let session_id = Uuid::new_v4();
        let sock = std::env::temp_dir().join(format!("egret-gitd-{}.sock", session_id.simple()));
        let mirror =
            std::env::temp_dir().join(format!("egret-gitd-{}.mirror", session_id.simple()));
        let state = std::env::temp_dir().join(format!("egret-gitd-{}.state", session_id.simple()));
        let wd = dir.join("k");
        let spec = LaunchSpec {
            session_id,
            volume_key: "k".into(),
            bearer: "t".into(),
            git_bearer: "g".into(),
            tls: None,
            dbt_version: "1.10".into(),
        };
        let got = l.launch(&spec).await.expect("launch");
        assert!(sock.is_file(), "the sidecar socket exists while running");
        assert!(mirror.join("marker").is_file(), "the mirror root exists");
        assert!(
            state.join("egret-gitd-state/marker").is_file(),
            "the sidecar state lives under the session state root"
        );
        l.stop(&got.pod_ref).await.unwrap();
        assert!(
            wd.join("term-seen").is_file(),
            "stop sent SIGTERM before killing the sidecar"
        );
        assert!(
            !sock.exists(),
            "stop removed the socket: {}",
            sock.display()
        );
        assert!(
            !mirror.exists(),
            "stop removed the mirror: {}",
            mirror.display()
        );
        assert!(
            !state.exists(),
            "stop removed the state root: {}",
            state.display()
        );
        l.stop(&got.pod_ref).await.unwrap(); // missing paths are ignored
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn stop_kills_a_sidecar_that_ignores_sigterm() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 missing; skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("egret-dbt-l-{}", Uuid::new_v4().simple()));
        let script = "import os,signal,socket,time\n\
            if os.environ.get('EGRET_DBT_ROLE')=='gitd':\n\
            \x20signal.signal(signal.SIGTERM, signal.SIG_IGN)\n\
            \x20os.makedirs(os.environ['TMPDIR']+'/egret-gitd-stuck', exist_ok=True)\n\
            \x20s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            \x20open(os.environ['EGRET_GITD_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            \x20time.sleep(300)\n\
            s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            open(os.environ['EGRET_DBT_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            time.sleep(300)";
        let l = SubprocessDbtLauncher::new(
            vec!["python3".into(), "-c".into(), script.into()],
            dir.clone(),
            Duration::from_secs(20),
        );
        let session_id = Uuid::new_v4();
        let state = std::env::temp_dir().join(format!("egret-gitd-{}.state", session_id.simple()));
        let spec = LaunchSpec {
            session_id,
            volume_key: "k".into(),
            bearer: "t".into(),
            git_bearer: "g".into(),
            tls: None,
            dbt_version: "1.10".into(),
        };
        let got = l.launch(&spec).await.expect("launch");
        let gpid = l
            .git_children
            .lock()
            .unwrap()
            .values()
            .next()
            .and_then(|c| c.id())
            .expect("git sidecar pid");
        assert!(state.join("egret-gitd-stuck").is_dir());
        l.stop(&got.pod_ref).await.unwrap();
        assert!(
            !alive_not_zombie(gpid as i32),
            "an unresponsive sidecar is killed after the grace period"
        );
        assert!(
            !state.exists(),
            "the state root is removed even after SIGKILL"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// L3: when the server dies at start, the redacted tail of its stderr is in the error, not
    /// only "exit status: 1".
    #[tokio::test]
    async fn a_server_that_dies_at_start_reports_its_stderr_without_secrets() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("python3 missing; skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("egret-dbt-l-{}", Uuid::new_v4().simple()));
        let script = "import os,socket,sys,time\n\
            if os.environ.get('EGRET_DBT_ROLE')=='gitd':\n\
            \x20s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            \x20open(os.environ['EGRET_GITD_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            \x20time.sleep(300)\n\
            sys.stderr.write('noise\\nError: invalid value for --profiles-dir token='+os.environ['EGRET_DBT_TOKEN']+'\\n')\n\
            sys.exit(1)";
        let l = SubprocessDbtLauncher::new(
            vec!["python3".into(), "-c".into(), script.into()],
            dir.clone(),
            Duration::from_secs(20),
        );
        let spec = LaunchSpec {
            session_id: Uuid::new_v4(),
            volume_key: "k".into(),
            bearer: "tok-secret-123".into(),
            git_bearer: "git-456".into(),
            tls: None,
            dbt_version: "1.10".into(),
        };
        let err = l.launch(&spec).await.expect_err("the server exits");
        assert!(err.contains("exited at start"), "{err}");
        assert!(err.contains("invalid value for --profiles-dir"), "{err}");
        assert!(
            !err.contains("tok-secret-123"),
            "the bearer is redacted: {err}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_server_that_never_listens_is_a_start_failure() {
        let dir = std::env::temp_dir().join(format!("egret-dbt-l-{}", Uuid::new_v4().simple()));
        let l = SubprocessDbtLauncher::new(
            vec!["sleep".into(), "300".into()],
            dir.clone(),
            Duration::from_millis(300),
        );
        let spec = LaunchSpec {
            session_id: Uuid::new_v4(),
            volume_key: "k".into(),
            bearer: "t".into(),
            git_bearer: "g".into(),
            tls: None,
            dbt_version: "1.10".into(),
        };
        let err = l.launch(&spec).await.unwrap_err();
        assert!(err.contains("did not listen"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn command_match_survives_a_shim_that_renames_the_program() {
        let cmd: Vec<String> = ["python3", "-c", "import os,time\ntime.sleep(300)"]
            .map(String::from)
            .to_vec();
        // Linux: the program name is in the line.
        assert!(command_matches(
            &cmd,
            "python3 -c import os,time\ntime.sleep(300)"
        ));
        // macOS: /usr/bin/python3 re-execs `.../Python.app/Contents/MacOS/Python`.
        assert!(command_matches(
            &cmd,
            "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/Versions/3.9/Resources/Python.app/Contents/MacOS/Python -c import os,time\ntime.sleep(300)"
        ));
        // Another process is not ours.
        assert!(!command_matches(&cmd, "/usr/bin/vim notes.txt"));
        assert!(!command_matches(&[], "python3"));
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// After an egret restart the child is not in memory: `stop` falls back to the recorded pid,
    /// and only for a process group leader running our command.
    #[tokio::test]
    async fn stop_after_restart_kills_by_recorded_pid() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("egret-dbt-l-{}", Uuid::new_v4().simple()));
        let script = "import os,socket,time\n\
            s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen()\n\
            open(os.environ.get('EGRET_DBT_PORT_FILE') or os.environ['EGRET_GITD_PORT_FILE'],'w').write(str(s.getsockname()[1]))\n\
            time.sleep(300)";
        let cmd = vec!["python3".to_string(), "-c".into(), script.into()];
        let first = SubprocessDbtLauncher::new(cmd.clone(), dir.clone(), Duration::from_secs(20));
        let spec = LaunchSpec {
            session_id: Uuid::new_v4(),
            volume_key: "k".into(),
            bearer: "t".into(),
            git_bearer: "g".into(),
            tls: None,
            dbt_version: "1.10".into(),
        };
        let got = first.launch(&spec).await.expect("launch");
        let pid: i32 = got.pod_ref.split('|').nth(1).unwrap().parse().unwrap();
        assert!(alive(pid));
        let sock =
            std::env::temp_dir().join(format!("egret-gitd-{}.sock", spec.session_id.simple()));
        let mirror =
            std::env::temp_dir().join(format!("egret-gitd-{}.mirror", spec.session_id.simple()));
        let state =
            std::env::temp_dir().join(format!("egret-gitd-{}.state", spec.session_id.simple()));
        std::fs::create_dir_all(&mirror).unwrap();
        std::fs::write(mirror.join("marker"), "x").unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("marker"), "x").unwrap();
        std::fs::write(&sock, "sock").unwrap();
        // A new launcher: same command, empty children map (the restarted process).
        let second = SubprocessDbtLauncher::new(cmd, dir.clone(), Duration::from_secs(20));
        second.stop(&got.pod_ref).await.unwrap();
        assert!(!sock.exists(), "a stop after restart removes the socket");
        assert!(!mirror.exists(), "a stop after restart removes the mirror");
        assert!(
            !state.exists(),
            "a stop after restart removes the state root"
        );
        for _ in 0..40 {
            if !alive_not_zombie(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!alive_not_zombie(pid), "killed through the recorded pid");
        // A pod_ref whose pid is not our process (here: this test process) is left alone.
        let me = std::process::id();
        second.stop(&format!("other|{me}")).await.unwrap();
        assert!(alive(me as i32));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `kill(pid, 0)` also succeeds for a zombie that its parent has not reaped yet.
    fn alive_not_zombie(pid: i32) -> bool {
        let out = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let st = String::from_utf8_lossy(&out.stdout);
        !st.trim().is_empty() && !st.trim().starts_with('Z')
    }

    /// A scratch directory removed on drop.
    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("egret-dbt-v-{}", Uuid::new_v4().simple()));
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn key(ws: Uuid, p: Uuid, u: Uuid) -> String {
        format!("{}-{}-{}", ws.simple(), p.simple(), u.simple())
    }

    fn launcher_in(dir: &std::path::Path) -> SubprocessDbtLauncher {
        SubprocessDbtLauncher::new(
            vec!["true".into()],
            dir.to_path_buf(),
            Duration::from_secs(1),
        )
    }

    #[tokio::test]
    async fn the_subprocess_launcher_refuses_a_minor_other_than_1_10() {
        let root = Tmp::new();
        let l = launcher_in(root.path());
        let spec = LaunchSpec {
            session_id: Uuid::new_v4(),
            volume_key: "k".into(),
            bearer: "t".into(),
            git_bearer: "g".into(),
            tls: None,
            dbt_version: "1.12".into(),
        };
        let err = l.launch(&spec).await.unwrap_err();
        assert!(
            err.contains("dbt_version_unavailable")
                && err.contains("1.12")
                && err.contains("dbt.launcher"),
            "{err}"
        );
        assert!(l.children.lock().unwrap().is_empty());
        assert!(l.git_children.lock().unwrap().is_empty());
    }

    #[test]
    fn volume_keys_parse_only_in_the_exact_shape() {
        let (w, p, u) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(parse_volume_key(&key(w, p, u)), Some((w, p, u)));
        for bad in [
            "",
            "k",
            "ws-proj-user",
            "../x-y-z",
            &format!("{}-{}", w.simple(), p.simple()),
        ] {
            assert_eq!(parse_volume_key(bad), None, "{bad}");
        }
        assert_eq!(parse_volume_key(&format!("{}-x", key(w, p, u))), None);
    }

    #[tokio::test]
    async fn deleting_a_project_removes_its_working_copies_and_nothing_else() {
        let root = Tmp::new();
        let (ws, other_ws) = (Uuid::new_v4(), Uuid::new_v4());
        let (p, q) = (Uuid::new_v4(), Uuid::new_v4());
        let (u1, u2) = (Uuid::new_v4(), Uuid::new_v4());
        let mine = [key(ws, p, u1), key(ws, p, u2)];
        let keep = [key(ws, q, u1), key(other_ws, p, u1)];
        for k in mine.iter().chain(keep.iter()) {
            std::fs::create_dir_all(root.path().join(k).join("repo")).unwrap();
            std::fs::write(root.path().join(k).join("repo/x.sql"), "select 1").unwrap();
            std::fs::write(root.path().join(format!("{k}.port")), "1").unwrap();
        }
        let l = launcher_in(root.path());
        let r = l.delete_project_volumes(ws, p).await;
        assert_eq!(
            r,
            VolumeCleanup {
                removed: 2,
                failed: vec![]
            }
        );
        for k in &mine {
            assert!(!root.path().join(k).exists(), "{k}");
            assert!(!root.path().join(format!("{k}.port")).exists());
        }
        for k in &keep {
            assert!(root.path().join(k).join("repo/x.sql").exists(), "{k}");
        }
        // Idempotent.
        assert_eq!(l.delete_project_volumes(ws, p).await.removed, 0);
    }

    #[tokio::test]
    async fn a_symlinked_working_copy_is_never_followed() {
        let root = Tmp::new();
        let outside = Tmp::new();
        std::fs::write(outside.path().join("precious"), "x").unwrap();
        let (ws, p, u) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        std::os::unix::fs::symlink(outside.path(), root.path().join(key(ws, p, u))).unwrap();
        let r = launcher_in(root.path()).delete_project_volumes(ws, p).await;
        assert_eq!(r.removed, 0);
        assert_eq!(r.failed.len(), 1, "{r:?}");
        assert!(outside.path().join("precious").exists());
    }

    #[tokio::test]
    async fn volume_owners_lists_only_well_formed_dirs() {
        let root = Tmp::new();
        let (ws, p, u) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        std::fs::create_dir_all(root.path().join(key(ws, p, u))).unwrap();
        std::fs::create_dir_all(root.path().join("notes")).unwrap();
        std::fs::write(root.path().join(format!("{}.port", key(ws, p, u))), "1").unwrap();
        let owners = launcher_in(root.path()).volume_owners().await.unwrap();
        assert_eq!(owners, vec![(ws, p)]);
    }
}
