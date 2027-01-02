//! `git ls-remote` probe used by the project connection test.
//!
//! The credential never touches argv or a config file: an HTTPS PAT travels as an
//! `http.extraHeader` handed to the child through `GIT_CONFIG_*` environment variables, and
//! an SSH deploy key is written to a 0600 file in a fresh private directory that is removed
//! before this function returns. Any secret that git echoes back in an error is redacted.

use crate::delivery::graph::{commit_id, Graph, History, MAX_COMMITS};
use base64::Engine as _;
use egret_egress::{DestinationError, Resolver, SsrfPolicy};
use std::collections::HashSet;
use std::net::IpAddr;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// Credential material resolved from a workspace secret.
pub enum GitCredential {
    /// `kubernetes.io/basic-auth`: username + PAT.
    Basic { username: String, password: String },
    /// `kubernetes.io/ssh-auth`: private key (PEM / OpenSSH).
    SshKey(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoteInfo {
    /// Branch the remote `HEAD` points at, when the remote advertises it.
    pub default_branch: Option<String>,
    /// Whether the branch asked about exists (`None` when none was asked about).
    pub branch_found: Option<bool>,
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Save-time subdirectory probe: short so a slow remote cannot hold a save for two minutes;
/// on timeout the save fails open.
const SUBDIRECTORY_TIMEOUT: Duration = Duration::from_secs(20);
/// Local `git ls-tree` after the clone: the remote work is done, so it must not hold the probe
/// (and its permit) open.
const LOCAL_LS_TREE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ERROR_CHARS: usize = 300;

/// A private temp directory that removes itself when dropped, including when the future that
/// owns it is cancelled mid-probe.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        Self::under(&std::env::temp_dir(), prefix)
    }

    fn under(base: &std::path::Path, prefix: &str) -> Self {
        Self(base.join(format!("{prefix}-{}", uuid::Uuid::new_v4())))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Parse `git ls-remote --symref <url> HEAD`: the first line is `ref: refs/heads/<b>\tHEAD`.
pub fn parse_symref(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|l| {
        let rest = l.strip_prefix("ref: refs/heads/")?;
        let (branch, target) = rest.split_once('\t')?;
        (target.trim() == "HEAD").then(|| branch.to_string())
    })
}

/// Strip every secret value and shorten, so an error is safe to show to the caller.
pub fn redact(msg: &str, secrets: &[&str]) -> String {
    let mut out = msg.trim().to_string();
    for s in secrets.iter().filter(|s| s.len() >= 4) {
        out = out.replace(s, "***");
    }
    // Keep the first useful line (git prefixes `fatal:`), drop the usage noise.
    let line = out
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("git failed")
        .trim()
        .to_string();
    if line.chars().count() > MAX_ERROR_CHARS {
        let cut: String = line.chars().take(MAX_ERROR_CHARS).collect();
        format!("{cut}…")
    } else {
        line
    }
}

/// Where a remote lives, as far as the egress guard and the pin are concerned.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct RemoteHost {
    pub host: String,
    pub port: u16,
    pub ssh: bool,
}

/// Host and port of a validated `repo_url` (https, ssh:// or scp-like). The ssh user is
/// deliberately not returned: callers compare where a credential goes, and a different user on
/// the same host still sends it to that host.
pub fn remote_host(raw: &str) -> Option<RemoteHost> {
    if raw.starts_with("https://") || raw.starts_with("ssh://") {
        let ssh = raw.starts_with("ssh://");
        let u = url::Url::parse(raw).ok()?;
        let host = u.host_str()?.trim_matches(['[', ']']).to_string();
        let port = u.port().unwrap_or(if ssh { 22 } else { 443 });
        return Some(RemoteHost { host, port, ssh });
    }
    let (left, _) = raw.split_once(':')?;
    let host = left.rsplit('@').next()?.trim_matches(['[', ']']);
    (!host.is_empty()).then(|| RemoteHost {
        host: host.to_string(),
        port: 22,
        ssh: true,
    })
}

/// An address the egress guard approved for `host`; git is made to dial exactly this.
#[derive(Debug, Clone)]
pub struct Pin {
    pub host: RemoteHost,
    pub ip: IpAddr,
}

/// Why the remote could not be vetted.
#[derive(Debug, PartialEq, Eq)]
pub enum VetError {
    /// Resolves into internal address space (loopback, private, link-local, metadata).
    Blocked,
    /// Does not resolve (or no host at all).
    Unresolvable,
}

/// Run the operator egress policy over the remote's host and return the pin.
pub async fn vet_remote(
    url: &str,
    policy: &SsrfPolicy,
    resolver: &dyn Resolver,
) -> Result<Pin, VetError> {
    let host = remote_host(url).ok_or(VetError::Unresolvable)?;
    // The guard speaks http(s) URLs; an ssh host is vetted as the same authority.
    let bracketed = if host.host.contains(':') {
        format!("[{}]", host.host)
    } else {
        host.host.clone()
    };
    let probe = format!("https://{bracketed}:{}/", host.port);
    match egret_egress::vet(&probe, policy, resolver).await {
        Ok(addrs) => Ok(Pin {
            ip: addrs[0].ip(),
            host,
        }),
        Err(DestinationError::Blocked(..)) => Err(VetError::Blocked),
        Err(_) => Err(VetError::Unresolvable),
    }
}

/// Probe `url`. `allow_protocols` is the `GIT_ALLOW_PROTOCOL` value; production passes
/// `https:ssh` (see [`ls_remote`]).
pub async fn ls_remote_with(
    url: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
) -> Result<RemoteInfo, String> {
    ls_remote_branch_with(url, cred, allow_protocols, pin, None).await
}

/// As [`ls_remote_with`], and when `branch` is given also says whether `refs/heads/<branch>`
/// exists on the remote (`RemoteInfo::branch_found`). `branch` is a validated branch name.
pub async fn ls_remote_branch_with(
    url: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    branch: Option<&str>,
) -> Result<RemoteInfo, String> {
    let want = branch.map(|b| format!("refs/heads/{b}"));
    // `--` keeps a URL from ever being parsed as an option, whatever validation did.
    let mut args: Vec<String> = ["ls-remote", "--symref", "--", url, "HEAD"]
        .iter()
        .map(|a| a.to_string())
        .collect();
    if let Some(w) = &want {
        args.push(w.clone());
    }
    let stdout = run_net(&args, None, cred, allow_protocols, pin, PROBE_TIMEOUT).await?;
    Ok(RemoteInfo {
        default_branch: parse_symref(&stdout),
        branch_found: want.as_ref().map(|w| {
            stdout
                .lines()
                .any(|l| l.split_once('\t').is_some_and(|(_, name)| name == w))
        }),
    })
}

/// Run one network `git` command (`ls-remote`, `clone`) with the credential and pin handling
/// described in the module docs; returns its stdout.
async fn run_net(
    args: &[String],
    cwd: Option<&std::path::Path>,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    timeout: Duration,
) -> Result<String, String> {
    run_net_program("git", args, cwd, cred, allow_protocols, pin, timeout).await
}

const OWN_LIMIT_GRACE: Duration = Duration::from_secs(5);

/// The `timeout` program, where the host has one (coreutils, busybox).
fn own_limit() -> Option<&'static std::path::Path> {
    static FOUND: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    FOUND
        .get_or_init(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join("timeout"))
                .find(|p| p.is_file())
        })
        .as_deref()
}

#[allow(clippy::too_many_arguments)]
async fn run_net_program(
    program: &str,
    args: &[String],
    cwd: Option<&std::path::Path>,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    timeout: Duration,
) -> Result<String, String> {
    // A server killed with -9 runs no clean-up, so git also ends by a limit of its own:
    // `timeout` ends the whole group a little after the limit used here.
    let mut cmd = match own_limit() {
        Some(limit) => {
            let seconds = (timeout + OWN_LIMIT_GRACE).as_secs().max(1);
            let mut cmd = Command::new(limit);
            // TERM, not KILL: uutils' `timeout` passes KILL to its child alone, not to `ssh`.
            cmd.args(["-k", "5"]).arg(seconds.to_string()).arg(program);
            cmd
        }
        None => Command::new(program),
    };
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    cmd.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", std::env::temp_dir())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", allow_protocols)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    // `GIT_CONFIG_*` entries. A credential header must never follow a redirect to another
    // host, so redirects are off for every probe.
    let mut conf: Vec<(&str, String)> = vec![("http.followRedirects", "false".into())];
    // Dial the address the guard approved, not whatever a second lookup returns.
    let mut ssh_pin = String::new();
    if let Some(p) = pin {
        if p.host.ssh {
            ssh_pin = format!(" -o HostName={} -o HostKeyAlias={}", p.ip, p.host.host);
        } else if p.host.host.parse::<IpAddr>().is_err() {
            conf.push((
                "http.curloptResolve",
                format!("{}:{}:{}", p.host.host, p.host.port, p.ip),
            ));
        }
    }

    let mut secrets: Vec<String> = Vec::new();
    // Removed on every way out, also when the caller drops this future.
    let mut _key_dir: Option<TempDir> = None;
    match cred {
        Some(GitCredential::Basic { username, password }) => {
            let token =
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
            conf.push(("http.extraHeader", format!("Authorization: Basic {token}")));
            secrets.extend([password.clone(), token]);
        }
        Some(GitCredential::SshKey(key)) => {
            let dir = TempDir::new("egret-dbt");
            std::fs::create_dir(dir.path()).map_err(|e| format!("cannot stage ssh key: {e}"))?;
            set_mode(dir.path(), 0o700);
            let path = dir.path().join("id");
            // A trailing newline is required by OpenSSH.
            let mut body = key.clone();
            if !body.ends_with('\n') {
                body.push('\n');
            }
            std::fs::write(&path, body).map_err(|e| format!("cannot stage ssh key: {e}"))?;
            set_mode(&path, 0o600);
            cmd.env(
                "GIT_SSH_COMMAND",
                format!(
                    "ssh -i {} -o IdentitiesOnly=yes -o BatchMode=yes \
                     -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=/dev/null \
                     -o ProxyCommand=none -o ProxyJump=none{ssh_pin}",
                    path.display()
                ),
            );
            secrets.push(key.clone());
            _key_dir = Some(dir);
        }
        None => {
            if !ssh_pin.is_empty() {
                cmd.env(
                    "GIT_SSH_COMMAND",
                    format!(
                        "ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new \
                         -o UserKnownHostsFile=/dev/null \
                         -o ProxyCommand=none -o ProxyJump=none{ssh_pin}"
                    ),
                );
            }
        }
    }
    cmd.env("GIT_CONFIG_COUNT", conf.len().to_string());
    for (i, (k, v)) in conf.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{i}"), k)
            .env(format!("GIT_CONFIG_VALUE_{i}"), v);
    }

    let result = match cmd.spawn() {
        Err(e) => Ok(Err(e)),
        Ok(child) => {
            let mut group = GroupGuard(child.id());
            let r = tokio::time::timeout(timeout, child.wait_with_output()).await;
            if r.is_ok() {
                group.0 = None;
            }
            r
        }
    };
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    match result {
        Err(_) => Err(format!("git timed out after {}s", timeout.as_secs())),
        Ok(Err(e)) => Err(format!("cannot run git: {e}")),
        Ok(Ok(out)) if out.status.success() => {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        Ok(Ok(out)) => Err(redact(&String::from_utf8_lossy(&out.stderr), &refs)),
    }
}

/// Production probe: only `https` and `ssh` remotes.
///
/// The host is vetted by the operator egress policy first and the vetted address is pinned,
/// so an internal address is never dialled and DNS cannot be rebound between check and use.
pub async fn ls_remote(
    url: &str,
    cred: Option<&GitCredential>,
    policy: &SsrfPolicy,
    resolver: &dyn Resolver,
) -> Result<RemoteInfo, String> {
    let pin = vet_remote(url, policy, resolver)
        .await
        .map_err(|e| match e {
            VetError::Blocked => "the repository host is not allowed".to_string(),
            VetError::Unresolvable => "the repository host does not resolve".to_string(),
        })?;
    ls_remote_with(url, cred, "https:ssh", Some(&pin)).await
}

/// Production probe for one branch: the same vetting and pinning as [`ls_remote`]. `Ok(false)`
/// is a reachable remote without that branch.
pub async fn branch_exists(
    url: &str,
    branch: &str,
    cred: Option<&GitCredential>,
    policy: &SsrfPolicy,
    resolver: &dyn Resolver,
) -> Result<bool, String> {
    let pin = vet_remote(url, policy, resolver)
        .await
        .map_err(|e| match e {
            VetError::Blocked => "the repository host is not allowed".to_string(),
            VetError::Unresolvable => "the repository host does not resolve".to_string(),
        })?;
    let info = ls_remote_branch_with(url, cred, "https:ssh", Some(&pin), Some(branch)).await?;
    Ok(info.branch_found.unwrap_or(false))
}

/// The commit `branch` points at, with the same vetting and pinning as [`branch_exists`].
pub async fn branch_tip(
    url: &str,
    branch: &str,
    cred: Option<&GitCredential>,
    policy: &SsrfPolicy,
    resolver: &dyn Resolver,
) -> Result<Option<String>, String> {
    let pin = vet_remote(url, policy, resolver)
        .await
        .map_err(|e| match e {
            VetError::Blocked => "the repository host is not allowed".to_string(),
            VetError::Unresolvable => "the repository host does not resolve".to_string(),
        })?;
    let want = format!("refs/heads/{branch}");
    let args: Vec<String> = ["ls-remote", "--", url, want.as_str()]
        .iter()
        .map(|a| a.to_string())
        .collect();
    let stdout = run_net(&args, None, cred, "https:ssh", Some(&pin), PROBE_TIMEOUT).await?;
    Ok(stdout.lines().find_map(|l| {
        l.split_once('\t')
            .filter(|(_, name)| *name == want)
            .map(|(sha, _)| sha.to_string())
    }))
}

/// Asks a remote whether a branch exists; a seam so a test needs no network.
#[async_trait::async_trait]
pub trait BranchProbe: Send + Sync {
    /// `Ok(false)`: the remote answered and has no such branch. `Err`: it could not be asked.
    async fn exists(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<bool, String>;

    /// The commit a branch points at on the remote; `Ok(None)`: it has no such branch.
    async fn tip(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<Option<String>, String>;
}

/// The real probe: `git ls-remote` through the egress guard.
pub struct GitBranchProbe;

#[async_trait::async_trait]
impl BranchProbe for GitBranchProbe {
    async fn exists(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<bool, String> {
        branch_exists(url, branch, cred, policy, resolver).await
    }

    async fn tip(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<Option<String>, String> {
        branch_tip(url, branch, cred, policy, resolver).await
    }
}

/// Asks a remote whether a subdirectory exists at the tip of a branch; a seam so a test needs no
/// network.
#[async_trait::async_trait]
pub trait SubdirectoryProbe: Send + Sync {
    /// `Ok(true)`/`Ok(false)`: the remote answered and the branch's tree has, or lacks, the
    /// directory. `Err`: it could not be asked.
    async fn exists(
        &self,
        url: &str,
        branch: &str,
        subdirectory: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<bool, String>;
}

/// The real probe: a shallow blobless clone of the branch through the egress guard, then
/// `git ls-tree` for the subdirectory.
pub struct GitSubdirectoryProbe;

#[async_trait::async_trait]
impl SubdirectoryProbe for GitSubdirectoryProbe {
    async fn exists(
        &self,
        url: &str,
        branch: &str,
        subdirectory: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<bool, String> {
        vetted_subdirectory_exists(
            url,
            branch,
            subdirectory,
            cred,
            policy,
            resolver,
            SUBDIRECTORY_TIMEOUT,
        )
        .await
    }
}

/// Test seam: the real probe with a shorter save-time timeout. The production timeout is a fixed
/// constant, not configuration.
#[doc(hidden)]
pub struct GitSubdirectoryProbeWithTimeout(pub Duration);

#[async_trait::async_trait]
impl SubdirectoryProbe for GitSubdirectoryProbeWithTimeout {
    async fn exists(
        &self,
        url: &str,
        branch: &str,
        subdirectory: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<bool, String> {
        vetted_subdirectory_exists(url, branch, subdirectory, cred, policy, resolver, self.0).await
    }
}

async fn vetted_subdirectory_exists(
    url: &str,
    branch: &str,
    subdirectory: &str,
    cred: Option<&GitCredential>,
    policy: &SsrfPolicy,
    resolver: &dyn Resolver,
    timeout: Duration,
) -> Result<bool, String> {
    let pin = vet_remote(url, policy, resolver)
        .await
        .map_err(|e| match e {
            VetError::Blocked => "the repository host is not allowed".to_string(),
            VetError::Unresolvable => "the repository host does not resolve".to_string(),
        })?;
    subdirectory_exists_with_timeout(
        url,
        branch,
        subdirectory,
        cred,
        "https:ssh",
        Some(&pin),
        timeout,
    )
    .await
}

// ── commit inspection (releases) ────────────────────────────────────────────

/// One commit, as a release records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitMeta {
    pub sha: String,
    pub author_email: Option<String>,
    pub author_name: Option<String>,
    pub subject: String,
    pub committed_at: chrono::DateTime<chrono::Utc>,
}

/// The commit a release is made from and the commits since the previous release.
#[derive(Debug, Clone)]
pub struct CommitReport {
    pub head: CommitMeta,
    /// Newest first, `head` included; capped at [`LOG_CAP`].
    pub log: Vec<CommitMeta>,
    /// The `pipelines/*.yml` files at `head`, read once so the release carries its own copy.
    pub pipelines: Vec<PipelineFile>,
    /// `head` and all its ancestors, for the delivery stage. Never a reason to refuse.
    pub history: History,
}

/// One `pipelines/<name>.yml` of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineFile {
    /// `pipelines/<name>.yml`
    pub path: String,
    /// The git blob id, which changes whenever the file does.
    pub blob_sha: String,
    /// `None` when the file is over [`crate::pipeline_spec::MAX_YAML_BYTES`].
    pub text: Option<String>,
}

/// Most pipeline files a release snapshots; a repository with more is refused, not truncated.
pub const MAX_PIPELINE_FILES: usize = 200;

/// Parses `git ls-tree` lines: `<mode> blob <oid>\t<path>`; keeps `pipelines/<x>.yml`.
pub fn parse_pipeline_tree(stdout: &str) -> Vec<(String, String)> {
    stdout
        .lines()
        .filter_map(|l| {
            let (meta, path) = l.split_once('\t')?;
            let mut f = meta.split_whitespace();
            let (_mode, kind, oid) = (f.next()?, f.next()?, f.next()?);
            let name = path.strip_prefix("pipelines/")?.strip_suffix(".yml")?;
            if kind != "blob" || name.is_empty() || name.contains('/') {
                return None;
            }
            Some((path.to_string(), oid.to_string()))
        })
        .collect()
}

pub const LOG_CAP: usize = 50;

#[derive(Debug)]
pub enum InspectError {
    /// The commit is not on the project's default branch, or the repository does not have it.
    /// The clone is `--single-branch`, so a commit that only lives on another branch is simply
    /// absent: the two cases cannot be told apart, and callers do not try to.
    NotOnDefaultBranch,
    Failed(String),
}

/// Reads a commit of a project's repository. The production implementation clones the default
/// branch without blobs; tests plug in a fake.
#[async_trait::async_trait]
pub trait CommitInspector: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    async fn inspect(
        &self,
        repo_url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        sha: &str,
        since: Option<&str>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<CommitReport, InspectError>;
}

/// `https` / `ssh` remotes only, vetted and pinned like the connection test.
pub struct GitCommitInspector;

#[async_trait::async_trait]
impl CommitInspector for GitCommitInspector {
    async fn inspect(
        &self,
        repo_url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        sha: &str,
        since: Option<&str>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<CommitReport, InspectError> {
        let pin = vet_remote(repo_url, policy, resolver).await.map_err(|e| {
            InspectError::Failed(match e {
                VetError::Blocked => "the repository host is not allowed".into(),
                VetError::Unresolvable => "the repository host does not resolve".into(),
            })
        })?;
        inspect_with(repo_url, branch, cred, "https:ssh", Some(&pin), sha, since).await
    }
}

const CLONE_TIMEOUT: Duration = Duration::from_secs(120);

/// Clone `branch` of `url` (no blobs) into a private directory and read `sha` from it.
pub async fn inspect_with(
    url: &str,
    branch: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    sha: &str,
    since: Option<&str>,
) -> Result<CommitReport, InspectError> {
    let dir = TempDir::new("egret-dbt-rel");
    let dir_path = dir.path().to_path_buf();
    let out = async {
        let args: Vec<String> = [
            "clone",
            "--quiet",
            "--bare",
            "--filter=blob:none",
            "--single-branch",
            "--branch",
            branch,
            "--",
            url,
            &dir_path.display().to_string(),
        ]
        .iter()
        .map(|a| a.to_string())
        .collect();
        run_net(&args, None, cred, allow_protocols, pin, CLONE_TIMEOUT)
            .await
            .map_err(InspectError::Failed)?;
        let local = |args: Vec<String>| {
            let dir = dir_path.clone();
            async move {
                let o = Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(&args)
                    .env_clear()
                    .env("PATH", std::env::var("PATH").unwrap_or_default())
                    .env("HOME", std::env::temp_dir())
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_NO_LAZY_FETCH", "1")
                    .stdin(Stdio::null())
                    .output()
                    .await
                    .map_err(|e| InspectError::Failed(format!("cannot run git: {e}")))?;
                Ok::<_, InspectError>(o)
            }
        };
        let sv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let spec = format!("{sha}^{{commit}}");
        // Absent from the single-branch clone, or present but not an ancestor of its tip.
        let on_branch = local(sv(&["cat-file", "-e", &spec]))
            .await?
            .status
            .success()
            && local(sv(&["merge-base", "--is-ancestor", sha, "HEAD"]))
                .await?
                .status
                .success();
        if !on_branch {
            return Err(InspectError::NotOnDefaultBranch);
        }
        let fmt = "--format=%H%x1f%ae%x1f%an%x1f%cI%x1f%s%x1e";
        let n = format!("-n{LOG_CAP}");
        let mut log = Vec::new();
        if let Some(prev) = since {
            let range = format!("{prev}..{sha}");
            let o = local(sv(&["log", &n, fmt, &range])).await?;
            if o.status.success() {
                log = parse_log(&String::from_utf8_lossy(&o.stdout));
            }
        }
        if log.is_empty() {
            let o = local(sv(&["log", &n, fmt, sha])).await?;
            if !o.status.success() {
                return Err(InspectError::Failed("cannot read the commit log".into()));
            }
            log = parse_log(&String::from_utf8_lossy(&o.stdout));
        }
        let head = log
            .iter()
            .find(|c| c.sha == sha)
            .cloned()
            .or_else(|| log.first().cloned())
            .ok_or_else(|| InspectError::Failed("empty commit log".into()))?;
        let tree = local(sv(&["ls-tree", sha, "--", "pipelines/"])).await?;
        if !tree.status.success() {
            return Err(InspectError::Failed("cannot list the pipelines".into()));
        }
        let listed = parse_pipeline_tree(&String::from_utf8_lossy(&tree.stdout));
        if listed.len() > MAX_PIPELINE_FILES {
            return Err(InspectError::Failed(format!(
                "more than {MAX_PIPELINE_FILES} pipeline files"
            )));
        }
        let mut pipelines = Vec::with_capacity(listed.len());
        for (path, blob_sha) in listed {
            // The clone has no blobs: this fetch is the one that needs the credential.
            let args = sv(&["cat-file", "blob", &blob_sha]);
            let out = run_net(
                &args,
                Some(&dir_path),
                cred,
                allow_protocols,
                pin,
                CLONE_TIMEOUT,
            )
            .await
            .map_err(InspectError::Failed)?;
            let text = (out.len() <= crate::pipeline_spec::MAX_YAML_BYTES).then_some(out);
            pipelines.push(PipelineFile {
                path,
                blob_sha,
                text,
            });
        }
        let history = history_of(&dir_path, sha, MAX_COMMITS).await;
        Ok(CommitReport {
            head,
            log,
            pipelines,
            history,
        })
    }
    .await;
    out
}

/// Why a repository's commits could not be read. The text goes to the log only, already
/// redacted.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    Unreachable(String),
    /// Too many commits, or a clone over the size limit.
    TooLong,
}

/// Reads all commits of a branch, to say what releases made earlier contain.
#[async_trait::async_trait]
pub trait HistoryReader: Send + Sync {
    async fn graph(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<Graph, ReadError>;
}

/// What one history clone may take.
#[derive(Debug, Clone, Copy)]
pub struct ReadLimits {
    pub time: Duration,
    pub commits: usize,
    /// Size of the clone on disk. A server that ignores the filter sends every file.
    pub bytes: u64,
}

impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            time: CLONE_TIMEOUT,
            commits: MAX_COMMITS,
            bytes: 1 << 30,
        }
    }
}

/// Name of the clone folders of [`GitHistoryReader`], without the random part.
pub const HISTORY_CLONE_PREFIX: &str = "egret-dbt-hist";

pub struct GitHistoryReader {
    pub tmp: std::path::PathBuf,
}

#[async_trait::async_trait]
impl HistoryReader for GitHistoryReader {
    async fn graph(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&GitCredential>,
        policy: &SsrfPolicy,
        resolver: &dyn Resolver,
    ) -> Result<Graph, ReadError> {
        let pin = vet_remote(url, policy, resolver).await.map_err(|e| {
            ReadError::Unreachable(match e {
                VetError::Blocked => "the repository host is not allowed".into(),
                VetError::Unresolvable => "the repository host does not resolve".into(),
            })
        })?;
        read_graph_with(
            &self.tmp,
            url,
            branch,
            cred,
            "https:ssh",
            Some(&pin),
            ReadLimits::default(),
        )
        .await
    }
}

/// Bytes under `dir`; files that vanish while it is read count for nothing.
fn size_of(dir: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => size_of(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Clone the commits of `branch` (no trees, no blobs) into a private folder under `tmp` and list
/// them. The folder and the git processes are gone when this returns or is dropped.
pub async fn read_graph_with(
    tmp: &std::path::Path,
    url: &str,
    branch: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    limits: ReadLimits,
) -> Result<Graph, ReadError> {
    let dir = TempDir::under(tmp, HISTORY_CLONE_PREFIX);
    let args: Vec<String> = [
        "clone",
        "--quiet",
        "--bare",
        "--filter=tree:0",
        "--no-tags",
        "--single-branch",
        "--branch",
        branch,
        "--",
        url,
        &dir.path().display().to_string(),
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    let too_big = async {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if size_of(dir.path()) > limits.bytes {
                return;
            }
        }
    };
    tokio::select! {
        r = run_net(&args, None, cred, allow_protocols, pin, limits.time) => {
            r.map_err(ReadError::Unreachable)?;
        }
        () = too_big => return Err(ReadError::TooLong),
    }
    if size_of(dir.path()) > limits.bytes {
        return Err(ReadError::TooLong);
    }
    let count = format!("--max-count={}", limits.commits + 1);
    let out = local_git(
        dir.path(),
        &["rev-list", "--parents", &count, "HEAD"],
        HISTORY_TIMEOUT,
    )
    .await
    .ok_or_else(|| ReadError::Unreachable("cannot list the commits".into()))?;
    if out.lines().count() > limits.commits {
        return Err(ReadError::TooLong);
    }
    Graph::parse(&out).map_err(ReadError::Unreachable)
}

const HISTORY_TIMEOUT: Duration = Duration::from_secs(30);

/// `sha` and all its ancestors, from a local clone. A walk that hits `limit` stores nothing: a
/// part of a history would read as "this change is not here".
async fn history_of(dir: &std::path::Path, sha: &str, limit: usize) -> History {
    let count = format!("--max-count={}", limit + 1);
    let Some(out) = local_git(dir, &["rev-list", &count, sha], HISTORY_TIMEOUT).await else {
        return History::Unreadable;
    };
    if out.lines().count() > limit {
        return History::TooLong;
    }
    match out.lines().map(commit_id).collect::<Option<HashSet<_>>>() {
        Some(all) if !all.is_empty() => History::Known(all),
        _ => History::Unreadable,
    }
}

/// A `git` command on a local clone: no network, its own process group, a time limit.
async fn local_git(dir: &std::path::Path, args: &[&str], timeout: Duration) -> Option<String> {
    let child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", std::env::temp_dir())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut group = GroupGuard(child.id());
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    group.0 = None;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Most save-time subdirectory probes that clone at once. A save that finds every permit taken
/// fails open like an unreachable remote instead of piling another clone onto the host.
const MAX_CONCURRENT_SUBDIRECTORY_PROBES: usize = 4;
static SUBDIRECTORY_PROBES: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(MAX_CONCURRENT_SUBDIRECTORY_PROBES);

/// Clone `branch` of `url` shallowly without blobs and say whether `subdirectory` is a directory
/// at the branch tip.
#[cfg(test)]
pub async fn subdirectory_exists_with(
    url: &str,
    branch: &str,
    subdirectory: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
) -> Result<bool, String> {
    subdirectory_exists_with_timeout(
        url,
        branch,
        subdirectory,
        cred,
        allow_protocols,
        pin,
        SUBDIRECTORY_TIMEOUT,
    )
    .await
}

async fn subdirectory_exists_with_timeout(
    url: &str,
    branch: &str,
    subdirectory: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    timeout: Duration,
) -> Result<bool, String> {
    subdirectory_exists_with_git(
        "git",
        url,
        branch,
        subdirectory,
        cred,
        allow_protocols,
        pin,
        timeout,
        LOCAL_LS_TREE_TIMEOUT,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn subdirectory_exists_with_git(
    program: &str,
    url: &str,
    branch: &str,
    subdirectory: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
    pin: Option<&Pin>,
    timeout: Duration,
    local_timeout: Duration,
) -> Result<bool, String> {
    let _permit = SUBDIRECTORY_PROBES
        .try_acquire()
        .map_err(|_| "subdirectory probe is busy".to_string())?;
    let dir = TempDir::new("egret-dbt-sub");
    let args: Vec<String> = [
        "clone",
        "--quiet",
        "--bare",
        "--filter=blob:none",
        "--depth",
        "1",
        "--single-branch",
        "--branch",
        branch,
        "--",
        url,
        &dir.path().display().to_string(),
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    run_net_program(program, &args, None, cred, allow_protocols, pin, timeout).await?;
    let mut cmd = Command::new(program);
    cmd.arg("-C")
        .arg(dir.path())
        .args(["ls-tree", "-d", "HEAD", "--", subdirectory])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", std::env::temp_dir())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let o = match cmd.spawn() {
        Err(e) => return Err(format!("cannot run git: {e}")),
        Ok(child) => {
            let pid = child.id();
            let r = tokio::time::timeout(local_timeout, child.wait_with_output()).await;
            if r.is_err() {
                kill_group(pid);
            }
            match r {
                Err(_) => return Err(format!("git timed out after {}s", local_timeout.as_secs())),
                Ok(Err(e)) => return Err(format!("cannot run git: {e}")),
                Ok(Ok(o)) => o,
            }
        }
    };
    if !o.status.success() {
        return Err("cannot list the branch tree".to_string());
    }
    Ok(!o.stdout.is_empty())
}

fn parse_log(s: &str) -> Vec<CommitMeta> {
    s.split('\u{1e}')
        .filter_map(|rec| {
            let mut f = rec.trim_matches('\n').split('\u{1f}');
            let sha = f.next()?.trim().to_string();
            if sha.len() != 40 {
                return None;
            }
            let email = f
                .next()
                .map(|e| e.trim().to_lowercase())
                .filter(|e| !e.is_empty());
            let name = f.next().map(str::to_string).filter(|e| !e.is_empty());
            let at = chrono::DateTime::parse_from_rfc3339(f.next()?.trim())
                .ok()?
                .with_timezone(&chrono::Utc);
            Some(CommitMeta {
                sha,
                author_email: email,
                author_name: name,
                subject: f.next().unwrap_or("").to_string(),
                committed_at: at,
            })
        })
        .collect()
}

/// Change request numbers named in a subject: `#12`, `(#12)`; each once, in order.
pub fn change_requests(subjects: &[&str]) -> Vec<i32> {
    let mut out: Vec<i32> = Vec::new();
    for s in subjects {
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'#' {
                let j = i + 1;
                let mut k = j;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j && k - j <= 9 {
                    if let Ok(n) = s[j..k].parse::<i32>() {
                        if !out.contains(&n) {
                            out.push(n);
                        }
                    }
                }
                i = k.max(i + 1);
            } else {
                i += 1;
            }
        }
    }
    out
}

/// Takes the whole process group down when dropped with a pid in it: after a timeout, and when
/// the future that waits for the process is itself dropped. `git` forks `ssh` and
/// `git-remote-https`, which killing `git` alone would leave running.
struct GroupGuard(Option<u32>);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        kill_group(self.0.take());
    }
}

fn signal_group(signal: &str, pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = std::process::Command::new("kill")
            .args([signal, "--", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// SIGINT one process.
pub(crate) fn int_process(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = std::process::Command::new("kill")
            .args(["-INT", "--", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// SIGINT the process group led by `pid`.
pub(crate) fn int_group(pid: Option<u32>) {
    signal_group("-INT", pid);
}

/// SIGTERM the process group led by `pid` (it was started with `process_group(0)`).
pub(crate) fn term_group(pid: Option<u32>) {
    signal_group("-TERM", pid);
}

/// SIGKILL the process group led by `pid` (it was started with `process_group(0)`).
pub(crate) fn kill_group(pid: Option<u32>) {
    signal_group("-KILL", pid);
}

#[cfg(unix)]
fn set_mode(p: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
}
#[cfg(not(unix))]
fn set_mode(_: &std::path::Path, _: u32) {}

#[cfg(test)]
mod tests {
    #[test]
    fn pipeline_tree_keeps_yml_files_one_level_down() {
        let out = "100644 blob aaa\tpipelines/daily.yml\n\
                   100644 blob bbb\tpipelines/README.md\n\
                   100644 blob ccc\tpipelines/sub/x.yml\n\
                   040000 tree ddd\tpipelines/dir.yml\n\
                   100644 blob eee\tpipelines/.yml\n";
        assert_eq!(
            super::parse_pipeline_tree(out),
            vec![("pipelines/daily.yml".to_string(), "aaa".to_string())]
        );
    }

    use super::*;

    #[test]
    fn symref_line_names_the_default_branch() {
        let out = "ref: refs/heads/trunk\tHEAD\n0123abc\tHEAD\n";
        assert_eq!(parse_symref(out).as_deref(), Some("trunk"));
        assert_eq!(parse_symref("0123abc\tHEAD\n"), None);
        assert_eq!(parse_symref(""), None);
    }

    #[test]
    fn redact_removes_secrets_and_keeps_one_line() {
        let msg = "fatal: unable to access 'https://x/': The requested URL returned error: 403 pat-SECRET-1234\nhint: more";
        let r = redact(msg, &["pat-SECRET-1234"]);
        assert!(!r.contains("SECRET"), "{r}");
        assert!(r.starts_with("fatal:"));
        assert!(!r.contains('\n'));
        assert!(redact(&"x".repeat(1000), &[]).chars().count() <= MAX_ERROR_CHARS + 1);
    }

    struct Fixed(&'static str);
    #[async_trait::async_trait]
    impl Resolver for Fixed {
        async fn resolve(
            &self,
            _: &str,
            port: u16,
        ) -> Result<Vec<std::net::SocketAddr>, std::io::Error> {
            Ok(vec![std::net::SocketAddr::new(
                self.0.parse().unwrap(),
                port,
            )])
        }
    }

    #[test]
    fn remote_host_reads_the_three_shapes() {
        let h = |u| remote_host(u).unwrap();
        assert_eq!(h("https://git.acme.io/a/b.git").port, 443);
        assert_eq!(h("https://git.acme.io:8443/a.git").port, 8443);
        assert_eq!(h("ssh://git@git.acme.io:2222/a.git").port, 2222);
        assert!(h("ssh://git@git.acme.io/a.git").ssh);
        let scp = h("git@git.acme.io:a/b.git");
        assert_eq!(
            (scp.host.as_str(), scp.port, scp.ssh),
            ("git.acme.io", 22, true)
        );
        assert_eq!(h("https://[::1]/a.git").host, "::1");
    }

    #[tokio::test]
    async fn vet_blocks_internal_space_and_pins_the_approved_ip() {
        let none = SsrfPolicy::default();
        for u in [
            "https://127.0.0.1/x.git",
            "git@10.0.0.1:x.git",
            "https://169.254.169.254/x.git",
        ] {
            assert_eq!(
                vet_remote(u, &none, &Fixed("93.184.216.34"))
                    .await
                    .unwrap_err(),
                VetError::Blocked,
                "{u}"
            );
        }
        // A public name that resolves internally is blocked unless the operator vouches for it.
        let r = Fixed("10.0.0.9");
        assert_eq!(
            vet_remote("https://git.acme.io/x.git", &none, &r)
                .await
                .unwrap_err(),
            VetError::Blocked
        );
        let allow = SsrfPolicy {
            allow_hosts: vec!["git.acme.io".into()],
        };
        let pin = vet_remote("https://git.acme.io/x.git", &allow, &r)
            .await
            .unwrap();
        assert_eq!(pin.ip.to_string(), "10.0.0.9");
        let ok = vet_remote("git@git.acme.io:x.git", &none, &Fixed("93.184.216.34"))
            .await
            .unwrap();
        assert_eq!(ok.ip.to_string(), "93.184.216.34");
    }

    /// The credential header must not follow a redirect to another host.
    #[tokio::test]
    async fn a_redirect_is_not_followed_so_the_credential_stays_put() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bport = b.local_addr().unwrap().port();
        let hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let h2 = hit.clone();
        tokio::spawn(async move {
            if b.accept().await.is_ok() {
                h2.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let aport = a.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = a.accept().await {
                let mut buf = [0u8; 2048];
                let _ = c.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{bport}/x.git/info/refs?service=git-upload-pack\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = c.write_all(resp.as_bytes()).await;
            }
        });
        let cred = GitCredential::Basic {
            username: "bot".into(),
            password: "S3cretPAT-1234".into(), // gitleaks:allow (test fixture)
        };
        let r = ls_remote_with(
            &format!("http://127.0.0.1:{aport}/x.git"),
            Some(&cred),
            "http",
            None,
        )
        .await;
        assert!(r.is_err());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !hit.load(std::sync::atomic::Ordering::SeqCst),
            "redirect target was contacted"
        );
    }

    /// A real local repository answers; the production probe refuses a `file` remote.
    #[tokio::test]
    async fn probes_a_local_repo_and_production_refuses_file_transport() {
        let dir = std::env::temp_dir().join(format!("egret-dbt-t-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        sh(&["init", "-q", "-b", "trunk"]);
        sh(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let url = dir.to_str().unwrap();
        let info = ls_remote_with(url, None, "file", None)
            .await
            .expect("local probe");
        assert_eq!(info.default_branch.as_deref(), Some("trunk"));
        let has = |b: &'static str| async move {
            ls_remote_branch_with(url, None, "file", None, Some(b))
                .await
                .expect("local probe")
                .branch_found
        };
        assert_eq!(has("trunk").await, Some(true));
        assert_eq!(has("nope").await, Some(false));
        assert!(
            ls_remote(
                url,
                None,
                &SsrfPolicy::default(),
                &egret_egress::SystemResolver
            )
            .await
            .is_err(),
            "file transport must be refused"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Release creation reads the commit from a real clone: on the branch, off it, unknown. The
    /// remote is a `file://` URL, so the clone goes through the transport a real remote uses and
    /// `--single-branch` fetches only the default branch (a plain path would be copied wholesale
    /// by git's local-clone shortcut, which no remote does).
    #[doc(hidden)]
    #[tokio::test]
    async fn inspects_commits_against_the_default_branch() {
        let _lock = probe_dirs_lock().await;
        let dir = std::env::temp_dir().join(format!("egret-dbt-t-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| -> String {
            let o = std::process::Command::new("git")
                .args(["-c", "user.name=Ann", "-c", "user.email=Ann@Example.com"])
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(o.status.success(), "git {args:?}");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        sh(&["init", "-q", "-b", "trunk"]);
        sh(&["commit", "-q", "--allow-empty", "-m", "first (#7)"]);
        let c1 = sh(&["rev-parse", "HEAD"]);
        sh(&["commit", "-q", "--allow-empty", "-m", "second #9 and #7"]);
        let c2 = sh(&["rev-parse", "HEAD"]);
        sh(&["checkout", "-q", "-b", "side"]);
        sh(&["commit", "-q", "--allow-empty", "-m", "side only"]);
        let side = sh(&["rev-parse", "HEAD"]);
        let url = &format!("file://{}", dir.to_str().unwrap());
        let go = |sha: String, since: Option<String>| async move {
            inspect_with(url, "trunk", None, "file", None, &sha, since.as_deref()).await
        };
        let r = go(c2.clone(), None).await.expect("on trunk");
        assert_eq!(r.head.sha, c2);
        assert_eq!(r.head.author_email.as_deref(), Some("ann@example.com"));
        assert_eq!(r.log.len(), 2);
        let r = go(c2.clone(), Some(c1.clone())).await.expect("since");
        assert_eq!(r.log.len(), 1);
        // The side branch is not even fetched; an unknown commit is just as absent. One error.
        assert!(matches!(
            go(side.clone(), None).await,
            Err(InspectError::NotOnDefaultBranch)
        ));
        assert!(matches!(
            go("0".repeat(40), None).await,
            Err(InspectError::NotOnDefaultBranch)
        ));
        // Proof that it is the clone, not the check, that hides the side commit.
        let probe = std::env::temp_dir().join(format!("egret-dbt-t-{}", uuid::Uuid::new_v4()));
        let cloned = std::process::Command::new("git")
            .args([
                "clone",
                "-q",
                "--bare",
                "--single-branch",
                "--branch",
                "trunk",
            ])
            .arg(url)
            .arg(&probe)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .output()
            .unwrap();
        assert!(cloned.status.success());
        let has_side = std::process::Command::new("git")
            .arg("-C")
            .arg(&probe)
            .args(["cat-file", "-e", &format!("{side}^{{commit}}")])
            .output()
            .unwrap();
        assert!(
            !has_side.status.success(),
            "a single-branch clone must not carry the side branch"
        );
        let _ = std::fs::remove_dir_all(probe);
        assert_eq!(
            change_requests(&["first (#7)", "second #9 and #7", "no number #", "x#12y"]),
            vec![7, 9, 12]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Live check against a public repository (network): `cargo test -p egret-dbt -- --ignored`.
    #[tokio::test]
    #[ignore = "needs network"]
    async fn live_public_remote_reports_its_default_branch() {
        let info = ls_remote(
            "https://github.com/dbt-labs/jaffle-shop.git",
            None,
            &SsrfPolicy::default(),
            &egret_egress::SystemResolver,
        )
        .await
        .expect("public repo reachable");
        assert!(info.default_branch.is_some());
        let err = ls_remote(
            "https://github.com/egret-data/definitely-not-here.git",
            None,
            &SsrfPolicy::default(),
            &egret_egress::SystemResolver,
        )
        .await
        .expect_err("missing repo must fail");
        assert!(!err.is_empty());
    }

    /// The real subdirectory probe: a shallow blobless clone of the branch, then `git ls-tree`.
    /// A directory is found, a missing path and a file are not, and a missing branch is an error
    /// to ask (never "no such directory").
    #[doc(hidden)]
    #[tokio::test]
    async fn finds_a_subdirectory_on_the_branch() {
        let _lock = probe_dirs_lock().await;
        let dir = std::env::temp_dir().join(format!("egret-dbt-t-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("analytics/shop")).unwrap();
        let sh = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.com"])
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(o.status.success(), "git {args:?}");
        };
        sh(&["init", "-q", "-b", "trunk"]);
        std::fs::write(dir.join("analytics/shop/dbt_project.yml"), "name: shop\n").unwrap();
        sh(&["add", "."]);
        sh(&["commit", "-q", "-m", "first"]);
        let url = format!("file://{}", dir.to_str().unwrap());
        let has = |sub: &'static str| {
            let url = url.clone();
            async move { subdirectory_exists_with(&url, "trunk", sub, None, "file", None).await }
        };
        assert!(has("analytics/shop").await.unwrap());
        assert!(has("analytics").await.unwrap());
        assert!(!has("nope/dir").await.unwrap());
        assert!(
            !has("analytics/shop/dbt_project.yml").await.unwrap(),
            "a file is not a subdirectory"
        );
        assert!(
            subdirectory_exists_with(&url, "no-such-branch", "analytics", None, "file", None)
                .await
                .is_err(),
            "a missing branch is a failure to ask, not a missing subdirectory"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    static PROBE_DIRS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn probe_dirs_lock() -> tokio::sync::MutexGuard<'static, ()> {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(guard) = PROBE_DIRS_LOCK.try_lock() {
                return guard;
            }
            if std::time::Instant::now() >= deadline {
                panic!("the probe directories lock stayed held for 15s: a probe test hung");
            }
            let _ =
                tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(10))).await;
        }
    }

    /// A remote that accepts TCP connections and never answers.
    async fn hanging_remote() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        (format!("http://127.0.0.1:{port}/shop.git"), task)
    }

    fn temp_dirs_with_prefix(
        prefix: &'static str,
    ) -> std::collections::HashSet<std::path::PathBuf> {
        std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix))
            })
            .collect()
    }

    fn subdirectory_temp_dirs() -> std::collections::HashSet<std::path::PathBuf> {
        temp_dirs_with_prefix("egret-dbt-sub-")
    }

    async fn wait_for_new_temp_dir(
        before: &std::collections::HashSet<std::path::PathBuf>,
        prefix: &'static str,
    ) -> std::path::PathBuf {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let created: Vec<_> = temp_dirs_with_prefix(prefix)
                .difference(before)
                .cloned()
                .collect();
            if let Some(dir) = created.into_iter().next() {
                return dir;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the clone never created its temp directory"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A local repository whose `trunk` branch holds `analytics/shop`.
    fn local_subdirectory_repo() -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("egret-dbt-t-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("analytics/shop")).unwrap();
        let sh = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.com"])
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(o.status.success(), "git {args:?}");
        };
        sh(&["init", "-q", "-b", "trunk"]);
        std::fs::write(dir.join("analytics/shop/dbt_project.yml"), "name: shop\n").unwrap();
        sh(&["add", "."]);
        sh(&["commit", "-q", "-m", "first"]);
        let url = format!("file://{}", dir.to_str().unwrap());
        (dir, url)
    }

    /// A walk that reaches its limit gives nothing, not the part it walked.
    #[tokio::test]
    async fn a_history_over_the_limit_is_not_kept() {
        let (dir, _) = local_subdirectory_repo();
        for n in ["second", "third"] {
            let o = std::process::Command::new("git")
                .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.com"])
                .args(["commit", "-q", "--allow-empty", "-m", n])
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(o.status.success());
        }
        let all = history_of(&dir, "HEAD", 3).await;
        let cut = history_of(&dir, "HEAD", 2).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(all, History::Known(h) if h.len() == 3));
        assert!(matches!(cut, History::TooLong));
    }

    /// KI-420 follow-up: the save-time subdirectory probe gives up at its own short timeout, not
    /// the two-minute clone timeout.
    #[tokio::test(start_paused = true)]
    async fn hanging_subdirectory_probe_uses_the_short_timeout() {
        let _lock = probe_dirs_lock().await;
        let (url, hang) = hanging_remote().await;
        let started = tokio::time::Instant::now();
        let r = subdirectory_exists_with(&url, "main", "analytics", None, "http", None).await;
        let elapsed = started.elapsed();
        hang.abort();
        let err = r.expect_err("a remote that never answers must fail");
        assert!(err.contains("timed out"), "{err}");
        assert!(
            elapsed <= Duration::from_secs(30),
            "the save-time probe waited {elapsed:?}, not the short timeout"
        );
    }

    /// A dropped probe future (a client disconnect) still removes its temp clone directory.
    #[tokio::test]
    async fn a_dropped_subdirectory_probe_removes_its_temp_dir() {
        let _lock = probe_dirs_lock().await;
        let (url, hang) = hanging_remote().await;
        let before = subdirectory_temp_dirs();
        let task = tokio::spawn(async move {
            subdirectory_exists_with(&url, "main", "analytics", None, "http", None).await
        });
        let dir = wait_for_new_temp_dir(&before, "egret-dbt-sub-").await;
        task.abort();
        let _ = task.await;
        hang.abort();
        let left = dir.exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!left, "the dropped probe left {} behind", dir.display());
    }

    /// A dropped release-clone future removes its temp clone directory.
    #[tokio::test]
    async fn a_dropped_inspect_removes_its_temp_dir() {
        let _lock = probe_dirs_lock().await;
        let (url, hang) = hanging_remote().await;
        let before = temp_dirs_with_prefix("egret-dbt-rel-");
        let task = tokio::spawn(async move {
            inspect_with(&url, "main", None, "http", None, &"0".repeat(40), None).await
        });
        let dir = wait_for_new_temp_dir(&before, "egret-dbt-rel-").await;
        task.abort();
        let _ = task.await;
        hang.abort();
        let left = dir.exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!left, "the dropped inspect left {} behind", dir.display());
    }

    /// A finished probe returns its permit: five sequential probes run with a four-permit limit.
    /// If a permit leaks, the fifth fails fast with "subdirectory probe is busy".
    #[tokio::test]
    async fn a_finished_probe_returns_its_permit() {
        let _lock = probe_dirs_lock().await;
        let (dir, url) = local_subdirectory_repo();
        let run = tokio::time::timeout(Duration::from_secs(30), async {
            for _ in 0..MAX_CONCURRENT_SUBDIRECTORY_PROBES + 1 {
                let r =
                    subdirectory_exists_with(&url, "trunk", "analytics/shop", None, "file", None)
                        .await;
                assert_eq!(r, Ok(true));
            }
        })
        .await;
        let _ = std::fs::remove_dir_all(dir);
        assert!(
            run.is_ok(),
            "sequential probes did not return their permits within 30s"
        );
    }

    /// Every save-time probe permit taken: another probe fails open without starting a clone.
    #[tokio::test]
    async fn a_busy_subdirectory_probe_fails_without_cloning() {
        let _lock = probe_dirs_lock().await;
        let permits = SUBDIRECTORY_PROBES
            .try_acquire_many(MAX_CONCURRENT_SUBDIRECTORY_PROBES as u32)
            .expect("could not take every probe permit: an earlier probe leaked its permit");
        let err = subdirectory_exists_with(
            "https://example.invalid/x.git",
            "main",
            "analytics",
            None,
            "file",
            None,
        )
        .await
        .expect_err("no permit means no clone");
        drop(permits);
        assert_eq!(err, "subdirectory probe is busy");
    }

    #[cfg(unix)]
    fn real_git_and_sleep() -> (String, String) {
        let find = |name: &str| -> String {
            let o = std::process::Command::new("sh")
                .args(["-c", &format!("command -v {name}")])
                .output()
                .unwrap();
            assert!(o.status.success(), "{name} not found on PATH");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        (find("git"), find("sleep"))
    }

    #[cfg(unix)]
    fn git_wrapper(dir: &std::path::Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("git-wrapper");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_string()
    }

    fn process_alive(pid: u32) -> bool {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            let state = stat
                .rsplit(')')
                .next()
                .and_then(|s| s.trim().chars().next());
            return state != Some('Z');
        }
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn kill_pid(pid: u32) {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    async fn wait_for_process_exit(pid: u32, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if !process_alive(pid) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn read_pid_file(path: &std::path::Path) -> u32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
            {
                return pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the fake git never wrote its pid file"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A server killed during a clone runs none of its own clean-up: git still ends, by a limit
    /// of its own. Forgetting the future stands for the kill.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_network_git_ends_without_its_parent() {
        let scratch = std::env::temp_dir().join(format!("egret-dbt-wrap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let (_, sleep_bin) = real_git_and_sleep();
        let child_file = scratch.join("child.pid");
        let program = git_wrapper(
            &scratch,
            &format!(
                "{sleep_bin} 300 &\necho $! > {}\nwait",
                child_file.display()
            ),
        );
        let mut run = Box::pin(async move {
            run_net_program(
                &program,
                &[],
                None,
                None,
                "file",
                None,
                Duration::from_secs(1),
            )
            .await
        });
        let pid = tokio::select! {
            pid = read_pid_file(&child_file) => pid,
            out = &mut run => panic!("ended before it started its child: {out:?}"),
        };
        std::mem::forget(run);
        let gone = wait_for_process_exit(pid, Duration::from_secs(15)).await;
        kill_pid(pid);
        let _ = std::fs::remove_dir_all(&scratch);
        assert!(gone, "git's child {pid} outlived the time limit");
    }

    /// A probe future dropped while its local `git ls-tree` runs kills that child process.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_local_ls_tree_kills_the_git_process() {
        let _lock = probe_dirs_lock().await;
        let (repo, url) = local_subdirectory_repo();
        let scratch = std::env::temp_dir().join(format!("egret-dbt-wrap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let (real_git, sleep_bin) = real_git_and_sleep();
        let pid_file = scratch.join("ls-tree.pid");
        let program = git_wrapper(
            &scratch,
            &format!(
                "for a in \"$@\"; do\n  if [ \"$a\" = ls-tree ]; then\n    echo $$ > {}\n    exec {} 300\n  fi\ndone\nexec {} \"$@\"",
                pid_file.display(),
                sleep_bin,
                real_git
            ),
        );
        let mut task = tokio::spawn(async move {
            subdirectory_exists_with_git(
                &program,
                &url,
                "trunk",
                "analytics/shop",
                None,
                "file",
                None,
                Duration::from_secs(30),
                Duration::from_secs(30),
            )
            .await
        });
        let pid = tokio::select! {
            pid = read_pid_file(&pid_file) => pid,
            out = &mut task => panic!("the probe finished before its ls-tree ran: {out:?}"),
        };
        task.abort();
        let _ = task.await;
        let gone = wait_for_process_exit(pid, Duration::from_secs(3)).await;
        kill_pid(pid);
        let _ = std::fs::remove_dir_all(&scratch);
        let _ = std::fs::remove_dir_all(&repo);
        assert!(gone, "a dropped ls-tree left git pid {pid} running");
    }

    /// A timed-out local `git ls-tree` kills the whole process group, grandchildren included.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_local_ls_tree_kills_its_process_group() {
        let _lock = probe_dirs_lock().await;
        let (repo, url) = local_subdirectory_repo();
        let scratch = std::env::temp_dir().join(format!("egret-dbt-wrap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let (real_git, sleep_bin) = real_git_and_sleep();
        let leader_file = scratch.join("leader.pid");
        let child_file = scratch.join("child.pid");
        let program = git_wrapper(
            &scratch,
            &format!(
                "for a in \"$@\"; do\n  if [ \"$a\" = ls-tree ]; then\n    echo $$ > {}\n    {} 300 &\n    echo $! > {}\n    wait\n    exit 0\n  fi\ndone\nexec {} \"$@\"",
                leader_file.display(),
                sleep_bin,
                child_file.display(),
                real_git
            ),
        );
        let r = subdirectory_exists_with_git(
            &program,
            &url,
            "trunk",
            "analytics/shop",
            None,
            "file",
            None,
            Duration::from_secs(30),
            Duration::from_millis(1500),
        )
        .await;
        let err = match r {
            Ok(v) => panic!("a hanging ls-tree returned {v:?} instead of timing out"),
            Err(e) => e,
        };
        if !err.contains("timed out") {
            let leftover = |file: &std::path::Path| {
                std::fs::read_to_string(file)
                    .ok()
                    .and_then(|t| t.trim().parse::<u32>().ok())
            };
            if let Some(pid) = leftover(&leader_file) {
                kill_pid(pid);
            }
            if let Some(pid) = leftover(&child_file) {
                kill_pid(pid);
            }
            let _ = std::fs::remove_dir_all(&scratch);
            let _ = std::fs::remove_dir_all(&repo);
            panic!("expected a local ls-tree timeout, got: {err}");
        }
        let leader = read_pid_file(&leader_file).await;
        let child = read_pid_file(&child_file).await;
        let leader_gone = wait_for_process_exit(leader, Duration::from_secs(3)).await;
        let child_gone = wait_for_process_exit(child, Duration::from_secs(3)).await;
        kill_pid(leader);
        kill_pid(child);
        let _ = std::fs::remove_dir_all(&scratch);
        let _ = std::fs::remove_dir_all(&repo);
        assert!(leader_gone, "timed-out ls-tree leader {leader} still runs");
        assert!(child_gone, "timed-out ls-tree child {child} still runs");
    }
}
