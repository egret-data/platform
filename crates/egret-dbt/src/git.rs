//! `git ls-remote` probe used by the project connection test.
//!
//! The credential never touches argv or a config file: an HTTPS PAT travels as an
//! `http.extraHeader` handed to the child through `GIT_CONFIG_*` environment variables, and
//! an SSH deploy key is written to a 0600 file in a fresh private directory that is removed
//! before this function returns. Any secret that git echoes back in an error is redacted.

use base64::Engine as _;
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
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ERROR_CHARS: usize = 300;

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

/// Probe `url`. `allow_protocols` is the `GIT_ALLOW_PROTOCOL` value; production passes
/// `https:ssh` (see [`ls_remote`]).
pub async fn ls_remote_with(
    url: &str,
    cred: Option<&GitCredential>,
    allow_protocols: &str,
) -> Result<RemoteInfo, String> {
    let mut cmd = Command::new("git");
    cmd.arg("ls-remote")
        .arg("--symref")
        // `--` keeps a URL from ever being parsed as an option, whatever validation did.
        .arg("--")
        .arg(url)
        .arg("HEAD")
        .env_clear()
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

    let mut secrets: Vec<String> = Vec::new();
    let mut key_dir: Option<std::path::PathBuf> = None;
    match cred {
        Some(GitCredential::Basic { username, password }) => {
            let token =
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
            cmd.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.extraHeader")
                .env(
                    "GIT_CONFIG_VALUE_0",
                    format!("Authorization: Basic {token}"),
                );
            secrets.extend([password.clone(), token]);
        }
        Some(GitCredential::SshKey(key)) => {
            let dir = std::env::temp_dir().join(format!("egret-dbt-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).map_err(|e| format!("cannot stage ssh key: {e}"))?;
            set_mode(&dir, 0o700);
            let path = dir.join("id");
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
                     -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=/dev/null",
                    path.display()
                ),
            );
            secrets.push(key.clone());
            key_dir = Some(dir);
        }
        None => {}
    }

    let result = tokio::time::timeout(PROBE_TIMEOUT, cmd.output()).await;
    if let Some(dir) = key_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    match result {
        Err(_) => Err(format!("git timed out after {}s", PROBE_TIMEOUT.as_secs())),
        Ok(Err(e)) => Err(format!("cannot run git: {e}")),
        Ok(Ok(out)) if out.status.success() => Ok(RemoteInfo {
            default_branch: parse_symref(&String::from_utf8_lossy(&out.stdout)),
        }),
        Ok(Ok(out)) => Err(redact(&String::from_utf8_lossy(&out.stderr), &refs)),
    }
}

/// Production probe: only `https` and `ssh` remotes.
pub async fn ls_remote(url: &str, cred: Option<&GitCredential>) -> Result<RemoteInfo, String> {
    ls_remote_with(url, cred, "https:ssh").await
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
        let info = ls_remote_with(url, None, "file")
            .await
            .expect("local probe");
        assert_eq!(info.default_branch.as_deref(), Some("trunk"));
        assert!(
            ls_remote(url, None).await.is_err(),
            "file transport must be refused"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Live check against a public repository (network): `cargo test -p egret-dbt -- --ignored`.
    #[tokio::test]
    #[ignore = "needs network"]
    async fn live_public_remote_reports_its_default_branch() {
        let info = ls_remote("https://github.com/dbt-labs/jaffle-shop.git", None)
            .await
            .expect("public repo reachable");
        assert!(info.default_branch.is_some());
        let err = ls_remote(
            "https://github.com/egret-data/definitely-not-here.git",
            None,
        )
        .await
        .expect_err("missing repo must fail");
        assert!(!err.is_empty());
    }
}
