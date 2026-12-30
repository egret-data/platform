//! [`JobExecutor`] that runs each job run in a directory of the host and each step as a child
//! process of its own process group. **Dev and tests only**, like `SubprocessDbtLauncher`: it
//! gives no isolation between runs, and the engine token is in the environment of dbt's own uid
//! (the Kubernetes executor keeps it out of reach; see the PR notes). What it does do for real is
//! what the runner relies on: check out the requested ref, kill the *whole process group* on
//! timeout or cancel, remember the group on disk so a restarted egret can still kill it, and
//! remove the directory (the pod's stand-in) however the run ends.

use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

use crate::job_runner::{JobExecutor, LogLine, Started, StepEnd};
use crate::run_store::RunPlanRow;

const POD_PREFIX: &str = "proc-";
/// `PATH` of a custom check: fixed, not the server's.
const CUSTOM_CHECK_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// A pod younger than this is never reported by `pods()`.
const ORPHAN_AFTER: Duration = Duration::from_secs(60);

pub struct ProcessJobExecutor {
    root: PathBuf,
    program: String,
    cancels: std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<Notify>>>,
}

fn pod_name(run: Uuid) -> String {
    format!("{POD_PREFIX}{run}")
}

impl ProcessJobExecutor {
    /// `program` is what runs a step: `dbt` in production-like use; tests point it at a script.
    pub fn new(root: PathBuf, program: impl Into<String>) -> Self {
        Self {
            root,
            program: program.into(),
            cancels: Default::default(),
        }
    }

    fn dir(&self, pod: &str) -> Option<PathBuf> {
        // The name comes from our own database column; still, never let it leave `root`.
        (pod.starts_with(POD_PREFIX) && !pod.contains(['/', '\\']) && !pod.contains(".."))
            .then(|| self.root.join(pod))
    }

    fn notify(&self, pod: &str) -> std::sync::Arc<Notify> {
        self.cancels
            .lock()
            .expect("cancels")
            .entry(pod.to_string())
            .or_default()
            .clone()
    }

    fn kill_recorded(&self, pod: &str) {
        if let Some(dir) = self.dir(pod) {
            if let Ok(s) = std::fs::read_to_string(dir.join(".pgid")) {
                crate::git::kill_group(s.trim().parse().ok());
            }
        }
    }

    async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|_| "git is not available".to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err("the repository could not be checked out".into())
        }
    }
}

fn plain(v: &Value, key: &str, extra: &str) -> Result<String, String> {
    // Profiles are Jinja-rendered: only a plain identifier alphabet may reach the file.
    let s = v.get(key).and_then(Value::as_str).unwrap_or("");
    let ok = !s.is_empty()
        && s.len() <= 255
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c) || extra.contains(c));
    if ok {
        Ok(s.to_string())
    } else {
        Err(format!("engine.{key} is missing or invalid"))
    }
}

/// Write `<pod>/profiles/profiles.yml` (JSON is valid YAML) and return the directory. The JWT
/// is referenced through `env_var`, never written.
fn write_profile(pod_dir: &Path, engine: &Value) -> Result<PathBuf, String> {
    if engine.get("adapter").and_then(Value::as_str) == Some("starrocks") {
        return write_starrocks_profile(pod_dir, engine);
    }
    let host = plain(engine, "host", ":[]")?;
    let user = plain(engine, "user", "")?;
    let catalog = plain(engine, "catalog", "")?;
    let schema = plain(engine, "schema", "")?;
    let port = engine
        .get("port")
        .and_then(Value::as_u64)
        .filter(|p| (1..=65535).contains(p))
        .ok_or("engine.port is missing or invalid")?;
    let scheme = match engine.get("http_scheme").and_then(Value::as_str) {
        Some("http") => "http",
        _ => "https",
    };
    let dir = pod_dir.join("profiles");
    std::fs::create_dir_all(&dir).map_err(|_| "the profile could not be written".to_string())?;
    let verify = engine.get("verify").and_then(Value::as_bool) != Some(false);
    // `cert` is always set: dbt-trino prints a warning when it is not.
    let mut cert = Value::Bool(verify);
    if scheme == "https" {
        if let Some(pem) = engine.get("tls_cert").and_then(Value::as_str) {
            let ca = dir.join("ca.pem");
            std::fs::write(&ca, pem).map_err(|_| "the profile could not be written".to_string())?;
            cert = Value::String(ca.to_string_lossy().into());
        }
    } else {
        cert = Value::Bool(true);
    }
    // Over plain http the Trino client cannot carry a bearer token (it would switch to https
    // and fail): such an engine (the demo's) takes the user name alone.
    let has_token = scheme == "https" && engine.get("token").and_then(Value::as_str).is_some();
    let mut out = serde_json::json!({
        "type": "trino",
        "method": if has_token { "jwt" } else { "none" },
        "user": user, "host": host, "port": port, "http_scheme": scheme,
        "database": catalog, "schema": schema, "threads": 4, "cert": cert,
    });
    if has_token {
        out["jwt_token"] = "{{ env_var('DBT_ENV_SECRET_EGRET_ENGINE_TOKEN') }}".into();
    }
    let doc = serde_json::json!({"egret": {"target": "dev", "outputs": {"dev": out}}});
    std::fs::write(dir.join("profiles.yml"), doc.to_string())
        .map_err(|_| "the profile could not be written".to_string())?;
    Ok(dir)
}

/// The file the StarRocks adapter reads the JWT from, relative to the pod directory. It sits
/// outside the checkout (`work`), the profile directory and `target`, so no artifact, saved
/// profile or `git` command can pick it up (decision D1 of the R1.5 plan).
pub(crate) const TOKEN_FILE: &str = "secrets/engine_token";

/// StarRocks: the profile names the token *file*, never the token. The file is written 0600 in a
/// 0700 directory and goes away with the pod directory; TLS to the FE is required and verified.
fn write_starrocks_profile(pod_dir: &Path, engine: &Value) -> Result<PathBuf, String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let fail = || "the profile could not be written".to_string();
    let host = plain(engine, "host", ":[]")?;
    let user = plain(engine, "user", "")?;
    let catalog = plain(engine, "catalog", "")?;
    let schema = plain(engine, "schema", "")?;
    let port = engine
        .get("port")
        .and_then(Value::as_u64)
        .filter(|p| (1..=65535).contains(p))
        .ok_or("engine.port is missing or invalid")?;
    let token = engine
        .get("token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty() && t.len() <= 16384 && !t.contains('\n'))
        .ok_or("engine.token is missing or invalid")?;
    let secrets = pod_dir.join("secrets");
    std::fs::create_dir_all(&secrets).map_err(|_| fail())?;
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o700))
        .map_err(|_| fail())?;
    let token_path = pod_dir.join(TOKEN_FILE);
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&token_path)
            .map_err(|_| fail())?;
        f.write_all(token.as_bytes()).map_err(|_| fail())?;
    }
    let dir = pod_dir.join("profiles");
    std::fs::create_dir_all(&dir).map_err(|_| fail())?;
    let mut out = serde_json::json!({
        "type": "starrocks",
        "host": host, "port": port, "username": user, "password": "",
        "catalog": catalog, "schema": schema, "threads": 4,
        "auth_plugin": "authentication_openid_connect_client",
        "openid_token_file": token_path.to_string_lossy(),
        "ssl_verify_cert": engine.get("verify").and_then(Value::as_bool) != Some(false),
    });
    if let Some(pem) = engine.get("tls_cert").and_then(Value::as_str) {
        let ca = dir.join("ca.pem");
        std::fs::write(&ca, pem).map_err(|_| fail())?;
        out["ssl_ca"] = ca.to_string_lossy().into();
    }
    let doc = serde_json::json!({"egret": {"target": "dev", "outputs": {"dev": out}}});
    std::fs::write(dir.join("profiles.yml"), doc.to_string()).map_err(|_| fail())?;
    Ok(dir)
}

#[async_trait]
impl JobExecutor for ProcessJobExecutor {
    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> Result<Started, String> {
        // This executor runs the host's dbt (1.10); it has no per-minor image. Refuse before
        // creating the directory or spawning anything, so it never silently runs 1.10 for a run
        // that asked for another minor.
        if !run.dbt_version.is_empty() && run.dbt_version != crate::validate::DEFAULT_DBT_VERSION {
            return Err(format!(
                "dbt_version_unavailable: dbt version {} has no image for the process job executor \
                 (dbt.job_executor = \"process\" runs {} only)",
                run.dbt_version,
                crate::validate::DEFAULT_DBT_VERSION
            ));
        }
        let pod = pod_name(run.id);
        let dir = self.dir(&pod).ok_or("bad run")?;
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| e.to_string())?;
        let work = dir.join("work");
        let work_s = work.to_string_lossy().to_string();
        let r = async {
            Self::git(&dir, &["clone", "--quiet", "--", &run.repo_url, &work_s]).await?;
            let r = if git_ref.is_empty() {
                run.default_branch.as_str()
            } else {
                git_ref
            };
            Self::git(&work, &["checkout", "--quiet", r, "--"]).await?;
            Self::git(&work, &["rev-parse", "HEAD"]).await
        }
        .await;
        match r {
            Ok(sha) => {
                let secret_lines: Vec<String> = run
                    .secret_values
                    .iter()
                    .filter(|(k, v)| {
                        crate::deploy_validate::secret_env_name_ok(k)
                            && crate::deploy_validate::env_value_allowed(v)
                    })
                    .map(|(k, v)| format!("{}{k}={v}", crate::deploy_validate::SECRET_ENV_PREFIX))
                    .collect();
                if let Value::Object(m) = &run.env_vars {
                    // Re-checked here although the API refuses them: a value with a newline would
                    // become a second variable in this file, and a name like PATH or LD_PRELOAD
                    // would change what runs.
                    let env: Vec<String> = m
                        .iter()
                        .filter_map(|(k, v)| {
                            let v = v.as_str().unwrap_or("");
                            (crate::deploy_validate::env_name_allowed(k)
                                && crate::deploy_validate::env_value_allowed(v))
                            .then(|| format!("{k}={v}"))
                        })
                        .chain(secret_lines)
                        .collect();
                    // Holds secret values: owner-only from creation, not after a umask-0644 write.
                    let _ = write_private(&dir.join(".env"), env.join("\n").as_bytes()).await;
                }
                Ok(Started {
                    pod_ref: pod,
                    git_sha: sha,
                })
            }
            Err(e) => {
                let _ = tokio::fs::remove_dir_all(&dir).await;
                Err(e)
            }
        }
    }

    async fn run_step(
        &self,
        pod_ref: &str,
        _index: usize,
        command: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.exec_step(pod_ref, Some(command), None, engine, timeout, logs)
            .await
    }

    async fn run_custom(
        &self,
        pod_ref: &str,
        run: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.exec_step(pod_ref, None, Some(run), engine, timeout, logs)
            .await
    }

    async fn artifact(&self, pod_ref: &str, name: &str) -> Option<Vec<u8>> {
        if !crate::job_runner::ARTIFACT_NAMES.contains(&name) {
            return None;
        }
        let work = self.dir(pod_ref)?.join("work");
        let name = name.to_string();
        // Blocking file work; never follows a link, bounded in size (see the trait's contract).
        tokio::task::spawn_blocking(move || {
            crate::job_runner::read_artifact_file(
                &work,
                &name,
                crate::job_runner::MAX_ARTIFACT_BYTES,
            )
        })
        .await
        .ok()
        .flatten()
    }

    /// The manifest goes to `<pod>/state/manifest.json`: next to the checkout, not in it (a
    /// project cannot ship its own over it), written through a temp file of its own and renamed,
    /// read-only. The directory is what `--state` gets.
    async fn put_state(&self, pod_ref: &str, manifest: &[u8]) -> Result<String, String> {
        let dir = self.dir(pod_ref).ok_or("unknown run")?;
        if !dir.is_dir() {
            return Err("unknown run".into());
        }
        let state = dir.join("state");
        let manifest = manifest.to_vec();
        let out = state.clone();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::create_dir_all(&state)?;
            let tmp = state.join(format!(".manifest-{}.tmp", Uuid::new_v4()));
            let written = (|| {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o444)
                    .open(&tmp)?;
                f.write_all(&manifest)?;
                f.sync_all()?;
                std::fs::rename(&tmp, state.join("manifest.json"))
            })();
            if written.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            written?;
            Ok(())
        })
        .await
        .map_err(|_| "the deferral state could not be staged".to_string())?
        .map_err(|_| "the deferral state could not be staged".to_string())?;
        Ok(out.to_string_lossy().to_string())
    }

    async fn abandon(&self, run: &RunPlanRow) {
        self.stop(&pod_name(run.id)).await;
    }

    async fn cancel(&self, pod_ref: &str) {
        self.notify(pod_ref).notify_one();
        self.kill_recorded(pod_ref);
    }

    async fn stop(&self, pod_ref: &str) {
        self.kill_recorded(pod_ref);
        self.cancels.lock().expect("cancels").remove(pod_ref);
        if let Some(dir) = self.dir(pod_ref) {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
    }

    async fn pods(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(mut rd) = tokio::fs::read_dir(&self.root).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                // Only pods at least a minute old: one that is still being started has no
                // `pod_ref` in the database yet and must not be taken for an orphan.
                let old = e
                    .metadata()
                    .await
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|a| a >= ORPHAN_AFTER);
                if let Some(n) = e.file_name().to_str() {
                    if n.starts_with(POD_PREFIX) && old {
                        out.push(n.to_string());
                    }
                }
            }
        }
        out
    }
}

impl ProcessJobExecutor {
    /// One child of the pod's checkout: `dbt <dbt>` or, for a custom check, `sh -c <shell>`.
    async fn exec_step(
        &self,
        pod_ref: &str,
        dbt: Option<&str>,
        shell: Option<&str>,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        let Some(dir) = self.dir(pod_ref) else {
            return StepEnd::Failed("unknown run".into());
        };
        let project_dir = dir.join("work");
        // The profile egret writes, as a session or a pod does: `egret`, target `dev`, the engine
        // reached with the run-as JWT. Without it a bare `dbt` looks for `~/.dbt` and fails.
        // A custom check that did not ask for the engine gets a null one: no profile, no token.
        let profiles = if shell.is_some() && engine.is_null() {
            dir.join("no-profile")
        } else {
            match write_profile(&dir, engine) {
                Ok(p) => p,
                Err(e) => return StepEnd::Failed(e),
            }
        };
        let mut cmd;
        if let Some(run) = shell {
            cmd = Command::new("sh");
            cmd.arg("-c").arg(run);
        } else {
            let command = dbt.unwrap_or_default();
            cmd = Command::new(&self.program);
            // The flags come last: a later `--profiles-dir` beats one a step carries itself.
            let words: Vec<&str> = command.split_whitespace().collect();
            cmd.args(&words);
            if command == crate::job_runner::DOCS_STEP {
                cmd.arg("--static"); // one self-contained index.html
            }
            cmd.arg("--profiles-dir")
                .arg(&profiles)
                .arg("--project-dir")
                .arg(&project_dir)
                .args(["--profile", "egret", "--target", "dev"]);
        }
        cmd.current_dir(&project_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        if shell.is_some() {
            // A custom check is code a project wrote: it starts from an empty environment, so
            // nothing of the server's (its secret key, database URL, cloud keys) reaches it.
            cmd.env_clear();
        }
        if let Ok(env) = std::fs::read_to_string(dir.join(".env")) {
            for l in env.lines() {
                // The names `start()` accepts only: a file edited since cannot add `LD_PRELOAD`.
                if let Some((k, v)) = l.split_once('=') {
                    if crate::deploy_validate::env_name_allowed(k) {
                        cmd.env(k, v);
                    }
                }
            }
        }
        // The StarRocks adapter reads a file (above); only Trino's profile asks for the variable.
        if engine.get("adapter").and_then(Value::as_str) != Some("starrocks") {
            if let Some(t) = engine.get("token").and_then(Value::as_str) {
                cmd.env("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN", t);
            }
        }
        if shell.is_some() {
            // Set last, so a run variable cannot replace them.
            let (home, tmp) = (dir.join("home"), dir.join("tmp"));
            let _ = std::fs::create_dir_all(&home);
            let _ = std::fs::create_dir_all(&tmp);
            cmd.env("PATH", CUSTOM_CHECK_PATH)
                .env("HOME", &home)
                .env("TMPDIR", &tmp)
                .env("LANG", "C.UTF-8")
                .env("EGRET_CI", "1")
                .env("EGRET_PROJECT_DIR", &project_dir);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return StepEnd::Failed("dbt could not be started".into()),
        };
        let pid = child.id();
        if let Some(p) = pid {
            let _ = tokio::fs::write(dir.join(".pgid"), p.to_string()).await;
        }
        let pump = |r: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
                    level: &'static str| {
            let tx = logs.clone();
            tokio::spawn(async move {
                if let Some(r) = r {
                    let mut lines = BufReader::new(r).lines();
                    while let Ok(Some(l)) = lines.next_line().await {
                        let _ = tx.send((level.to_string(), l));
                    }
                }
            })
        };
        let out = pump(
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            "info",
        );
        let err = pump(
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            "error",
        );
        let cancelled = self.notify(pod_ref);
        let end = tokio::select! {
            r = child.wait() => match r {
                Ok(s) if s.success() => StepEnd::Success,
                Ok(s) => StepEnd::Failed(format!("{} exited with status {}", if shell.is_some() { "the command" } else { "dbt" }, s.code().unwrap_or(-1))),
                Err(_) => StepEnd::Failed("dbt could not be waited for".into()),
            },
            _ = tokio::time::sleep(timeout) => StepEnd::TimedOut,
            _ = cancelled.notified() => StepEnd::Cancelled,
        };
        if matches!(end, StepEnd::TimedOut | StepEnd::Cancelled) {
            // The whole group, not just dbt: a `sleep 300 &` it started dies with it.
            crate::git::kill_group(pid);
            let _ = child.kill().await;
        }
        // A grandchild that kept the pipe open would hold the pumps; the group is dead by now.
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            let _ = out.await;
            let _ = err.await;
        })
        .await;
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    fn run_plan(dbt_version: &str) -> RunPlanRow {
        RunPlanRow {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            workspace_id: Uuid::new_v4(),
            job_id: Some(Uuid::new_v4()),
            freshness: false,
            environment_id: Uuid::new_v4(),
            release_id: None,
            pinned_sha: None,
            git_ref: None,
            steps: vec!["build".into()],
            timeout_s: 60,
            copy_timeout_s: 0,
            generate_docs: false,
            env_git_ref: None,
            target_catalog: "c".into(),
            target_schema: "s".into(),
            dbt_version: dbt_version.into(),
            env_vars: serde_json::json!({}),
            secret_env: serde_json::json!({}),
            secret_values: Default::default(),
            run_as_principal: "svc-nightly".into(),
            engine_database_id: Uuid::new_v4(),
            repo_url: "/nonexistent/egret-test-repo".into(),
            default_branch: "main".into(),
            subdirectory: "".into(),
            defer_environment_id: None,
            defer_job_id: None,
        }
    }

    /// The process executor runs the host's dbt (1.10). It refuses any other version before
    /// creating the pod directory or spawning anything; an empty version and 1.10 proceed.
    #[tokio::test]
    async fn start_refuses_a_dbt_version_other_than_1_10_before_spawning() {
        let root = std::env::temp_dir().join(format!("egret-proc-ver-{}", Uuid::new_v4()));
        let marker = root.join("spawned");
        let script = root.join("fake-dbt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exec = ProcessJobExecutor::new(root.join("pods"), script.to_str().unwrap());
        for bad in ["1.11", "1.12", " 1.10"] {
            let err = exec.start(&run_plan(bad), "main").await.unwrap_err();
            assert!(err.contains("dbt_version_unavailable"), "{bad:?}: {err}");
            assert!(
                err.contains(bad) && err.contains("dbt.job_executor"),
                "{bad:?}: {err}"
            );
            assert!(!root.join("pods").exists(), "no pod directory for {bad:?}");
            assert!(!marker.exists(), "nothing spawned for {bad:?}");
        }
        // Empty or 1.10 passes the guard: the failure is the git checkout, not the version.
        for ok in ["", "1.10"] {
            let err = exec.start(&run_plan(ok), "main").await.unwrap_err();
            assert!(!err.contains("dbt_version_unavailable"), "{ok:?}: {err}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Staging goes through a temp file of its own per call: concurrent calls (two session
    /// commands, a retry) never collide on a shared name, each succeeds, `manifest.json` is
    /// always one whole manifest, read-only, and no temp file is left. (With one fixed temp
    /// name, `create_new` makes all but one of the callers fail.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_put_state_calls_use_temp_files_of_their_own() {
        let root = std::env::temp_dir().join(format!("egret-put-state-{}", Uuid::new_v4()));
        let run = Uuid::new_v4();
        let pod = pod_name(run);
        std::fs::create_dir_all(root.join(&pod)).unwrap();
        let exec = Arc::new(ProcessJobExecutor::new(root.clone(), "dbt"));
        let manifests: Vec<Vec<u8>> = (0..16)
            .map(|i| format!(r#"{{"n":{i}}}"#).into_bytes())
            .collect();
        let calls: Vec<_> = manifests
            .iter()
            .cloned()
            .map(|m| {
                let (exec, pod) = (exec.clone(), pod.clone());
                tokio::spawn(async move { exec.put_state(&pod, &m).await })
            })
            .collect();
        for call in calls {
            call.await
                .unwrap()
                .expect("a concurrent staging call failed");
        }
        let dir = root.join(&pod).join("state");
        let file = dir.join("manifest.json");
        let body = std::fs::read(&file).unwrap();
        assert!(manifests.contains(&body), "a torn manifest: {body:?}");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o444
        );
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("manifest.json")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A custom check starts from an empty environment: a variable of the server (its secret key,
    /// say) is not in the child, `PATH`, `HOME` and `TMPDIR` are fixed, and a run variable cannot
    /// replace them. The engine token (the CI run-as account's) and the `EGRET_*` ones are there.
    #[tokio::test]
    async fn a_custom_check_does_not_see_the_environment_of_the_server() {
        let secret = format!("srv-{}", Uuid::new_v4());
        std::env::set_var("EGRET_SECURITY__SECRET_KEY", &secret);
        std::env::set_var(
            "EGRET_TEST_SERVER_URL",
            format!("postgres://x:{secret}@h/db"),
        );
        let root = std::env::temp_dir().join(format!("egret-proc-env-{}", Uuid::new_v4()));
        let run = Uuid::new_v4();
        let pod = pod_name(run);
        std::fs::create_dir_all(root.join(&pod).join("work")).unwrap();
        // A variable of the run tries to take over `PATH` and `HOME`.
        std::fs::write(
            root.join(&pod).join(".env"),
            "PATH=/evil\nHOME=/evil\nPROJECT_VAR=ok\n",
        )
        .unwrap();
        let exec = ProcessJobExecutor::new(root.clone(), "unused");
        let engine = serde_json::json!({"host": "trino", "port": 8080, "http_scheme": "http",
            "user": "svc", "catalog": "cat", "schema": "sch", "token": "run-as-token",
            "verify": true, "tls_cert": null});
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = exec
            .run_custom(&pod, "/usr/bin/env", &engine, Duration::from_secs(20), tx)
            .await;
        assert!(matches!(end, StepEnd::Success), "{end:?}");
        let mut out = String::new();
        while let Ok((_, l)) = rx.try_recv() {
            out.push_str(&l);
            out.push('\n');
        }
        assert!(!out.contains(&secret), "the server's secret leaked: {out}");
        assert!(!out.contains("EGRET_SECURITY__SECRET_KEY"), "{out}");
        assert!(!out.contains("EGRET_TEST_SERVER_URL"), "{out}");
        let pod_dir = root.join(&pod);
        assert!(
            out.contains(&format!("PATH={CUSTOM_CHECK_PATH}\n")),
            "{out}"
        );
        assert!(
            out.contains(&format!("HOME={}\n", pod_dir.join("home").display())),
            "{out}"
        );
        assert!(
            out.contains(&format!("TMPDIR={}\n", pod_dir.join("tmp").display())),
            "{out}"
        );
        assert!(out.contains("LANG=C.UTF-8\n"), "{out}");
        assert!(out.contains("EGRET_CI=1\n"), "{out}");
        assert!(
            out.contains("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN=run-as-token"),
            "{out}"
        );
        assert!(out.contains("PROJECT_VAR=ok\n"), "{out}");
        assert!(!out.contains("/evil"), "{out}");
        // Nothing else of the server's environment: only the names above.
        let names: Vec<&str> = out
            .lines()
            .filter_map(|l| l.split_once('=').map(|x| x.0))
            .collect();
        for n in &names {
            assert!(
                [
                    "PATH",
                    "HOME",
                    "TMPDIR",
                    "LANG",
                    "EGRET_CI",
                    "EGRET_PROJECT_DIR",
                    "DBT_ENV_SECRET_EGRET_ENGINE_TOKEN",
                    "PROJECT_VAR",
                    "PWD",
                    "SHLVL",
                    "_",
                    "OLDPWD",
                ]
                .contains(n),
                "unexpected variable {n}: {out}"
            );
        }
        std::env::remove_var("EGRET_SECURITY__SECRET_KEY");
        std::env::remove_var("EGRET_TEST_SERVER_URL");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Without an engine (a check that did not ask for one) the script sees no token and no
    /// profile; a `.env` written after `start()` cannot add `LD_PRELOAD` or a secret name.
    #[tokio::test]
    async fn a_custom_check_without_the_engine_sees_no_token_and_no_loader_variables() {
        let root = std::env::temp_dir().join(format!("egret-proc-noeng-{}", Uuid::new_v4()));
        let run = Uuid::new_v4();
        let pod = pod_name(run);
        std::fs::create_dir_all(root.join(&pod).join("work")).unwrap();
        std::fs::write(
            root.join(&pod).join(".env"),
            "LD_PRELOAD=/evil.so\nDBT_ENV_SECRET_EGRET_ENGINE_TOKEN=stolen\nDBT_ENV_SECRET_OTHER=x\nlower=1\nPROJECT_VAR=ok\n",
        )
        .unwrap();
        let exec = ProcessJobExecutor::new(root.clone(), "unused");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = exec
            .run_custom(
                &pod,
                "/usr/bin/env",
                &serde_json::Value::Null,
                Duration::from_secs(20),
                tx,
            )
            .await;
        assert!(matches!(end, StepEnd::Success), "{end:?}");
        let mut out = String::new();
        while let Ok((_, l)) = rx.try_recv() {
            out.push_str(&l);
            out.push('\n');
        }
        for bad in [
            "LD_PRELOAD",
            "ENGINE_TOKEN",
            "stolen",
            "DBT_ENV_SECRET",
            "lower=",
        ] {
            assert!(!out.contains(bad), "{bad} reached the check: {out}");
        }
        assert!(out.contains("PROJECT_VAR=ok\n"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A `run-operation` step reaches dbt as the macro and ONE `--args` element, however hostile
    /// the value; the profile flags come after them, and no shell reads the command.
    #[tokio::test]
    async fn a_run_operation_reaches_dbt_as_separate_argv_elements_with_the_profile_flags_last() {
        let root = std::env::temp_dir().join(format!("egret-proc-runop-{}", Uuid::new_v4()));
        let run = Uuid::new_v4();
        let pod = pod_name(run);
        std::fs::create_dir_all(root.join(&pod).join("work")).unwrap();
        let script = root.join("fake-dbt");
        std::fs::write(
            &script,
            "#!/bin/sh\nfor a in \"$@\"; do printf 'ARG:%s\\n' \"$a\"; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exec = ProcessJobExecutor::new(root.clone(), script.to_str().unwrap());
        let engine = serde_json::json!({"host": "trino", "port": 8080, "http_scheme": "http",
            "user": "svc", "catalog": "cat", "schema": "sch", "token": "SECRET-JWT",
            "verify": true, "tls_cert": null});
        let mut args = serde_json::Map::new();
        args.insert(
            "t".into(),
            serde_json::json!("a b; rm -rf / $(x) --target prod\n--select *"),
        );
        args.insert("n".into(), serde_json::json!(7));
        let command = crate::run_operation::command("purge", &args).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = exec
            .run_step(&pod, 0, &command, &engine, Duration::from_secs(20), tx)
            .await;
        assert!(matches!(end, StepEnd::Success), "{end:?}");
        let mut argv = Vec::new();
        while let Ok((_, l)) = rx.try_recv() {
            if let Some(a) = l.strip_prefix("ARG:") {
                argv.push(a.to_string());
            }
        }
        let json = command.split_whitespace().nth(3).unwrap().to_string();
        assert_eq!(&argv[..3], ["run-operation", "purge", "--args"], "{argv:?}");
        assert_eq!(argv[3], json, "{argv:?}");
        assert_eq!(
            argv[4..].iter().filter(|a| a.starts_with("--")).count(),
            4,
            "{argv:?}"
        );
        assert_eq!(
            argv.iter().filter(|a| *a == "--target").count(),
            1,
            "{argv:?}"
        );
        let i = argv.iter().position(|a| a == "--profiles-dir").unwrap();
        assert!(i > 3, "the profile flags come after the step: {argv:?}");
        assert_eq!(argv[argv.len() - 2..], ["--target", "dev"], "{argv:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// StarRocks (G7a, decision D1): dbt reads the JWT from a file. The profile names the file and
    /// never holds the token, the file is 0600 in a 0700 directory outside the checkout and the
    /// profile directory, the environment does not carry it, and a run for another adapter is
    /// not affected.
    #[tokio::test]
    async fn a_starrocks_token_is_in_one_private_file_and_not_in_the_profile_or_environment() {
        let root = std::env::temp_dir().join(format!("egret-proc-sr-{}", Uuid::new_v4()));
        let run = Uuid::new_v4();
        let pod = pod_name(run);
        let pod_dir = root.join(&pod);
        std::fs::create_dir_all(pod_dir.join("work")).unwrap();
        let script = root.join("fake-dbt");
        // Prints the profile and the environment as dbt would see them.
        std::fs::write(
            &script,
            "#!/bin/sh\nprev=; for a in \"$@\"; do [ \"$prev\" = --profiles-dir ] && cat $a/profiles.yml; prev=$a; done\nenv\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exec = ProcessJobExecutor::new(root.clone(), script.to_str().unwrap());
        let token = "SR-JWT-SECRET-0123456789";
        let engine = serde_json::json!({"adapter": "starrocks", "host": "sr-fe", "port": 9030,
            "user": "alice", "catalog": "default_catalog", "schema": "sch", "token": token,
            "verify": true, "tls_cert": "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"});
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = exec
            .run_step(&pod, 0, "build", &engine, Duration::from_secs(20), tx)
            .await;
        assert!(matches!(end, StepEnd::Success), "{end:?}");
        let mut out = String::new();
        while let Ok((_, l)) = rx.try_recv() {
            out.push_str(&l);
            out.push('\n');
        }
        // The profile (as dbt printed it) and the environment: no token.
        assert!(
            !out.contains(token),
            "the token reached the profile or env: {out}"
        );
        assert!(out.contains("\"type\":\"starrocks\""), "{out}");
        assert!(
            out.contains("authentication_openid_connect_client"),
            "{out}"
        );
        assert!(out.contains("openid_token_file"), "{out}");
        assert!(out.contains("\"ssl_verify_cert\":true"), "{out}");
        assert!(out.contains("ssl_ca"), "{out}");
        assert!(!out.contains("ENGINE_TOKEN"), "{out}");
        // The file: exactly the token, 0600, in a 0700 directory.
        let file = pod_dir.join(TOKEN_FILE);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), token);
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        // Nothing else on disk holds it: not the checkout (where `target/` artifacts go), not
        // the profile directory.
        fn holds(dir: &std::path::Path, needle: &str) -> bool {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .any(|e| {
                    let p = e.path();
                    if p.is_dir() {
                        holds(&p, needle)
                    } else {
                        std::fs::read_to_string(&p).is_ok_and(|c| c.contains(needle))
                    }
                })
        }
        assert!(!holds(&pod_dir.join("work"), token));
        assert!(!holds(&pod_dir.join("profiles"), token));
        // A token that could break out of its file is refused rather than written.
        let mut bad = engine.clone();
        bad["token"] = "a\nb".into();
        assert!(write_profile(&pod_dir, &bad).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A step runs with a profile egret writes (`egret`, target `dev`), as sessions and pods do:
    /// a bare `dbt` has no `~/.dbt` and fails before it starts. The engine's JWT is read from the
    /// environment, never written to the file, and a value that could carry Jinja is refused.
    #[tokio::test]
    async fn a_step_runs_with_the_profile_egret_writes() {
        let root = std::env::temp_dir().join(format!("egret-proc-prof-{}", Uuid::new_v4()));
        let run = Uuid::new_v4();
        let pod = pod_name(run);
        std::fs::create_dir_all(root.join(&pod).join("work")).unwrap();
        let script = root.join("fake-dbt");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"args: $@\"\nprev=; for a in \"$@\"; do [ \"$prev\" = --profiles-dir ] && cat $a/profiles.yml; prev=$a; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exec = ProcessJobExecutor::new(root.clone(), script.to_str().unwrap());
        let engine = |host: &str| {
            serde_json::json!({"host": host, "port": 8080, "http_scheme": "http", "user": "svc",
                "catalog": "cat", "schema": "sch", "token": "SECRET-JWT", "verify": true,
                "tls_cert": null})
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let end = exec
            .run_step(
                &pod,
                0,
                "build --select x",
                &engine("trino"),
                Duration::from_secs(20),
                tx,
            )
            .await;
        assert!(matches!(end, StepEnd::Success), "{end:?}");
        let mut out = String::new();
        while let Ok((_, l)) = rx.try_recv() {
            out.push_str(&l);
            out.push('\n');
        }
        assert!(
            out.contains("--profile egret") && out.contains("--target dev"),
            "{out}"
        );
        assert!(
            out.contains("--profiles-dir") && out.contains("--project-dir"),
            "{out}"
        );
        assert!(
            out.contains("\"database\": \"cat\"") || out.contains("\"database\":\"cat\""),
            "{out}"
        );
        assert!(
            out.contains("\"method\":\"none\"") && !out.contains("jwt_token"),
            "an http engine takes the user name alone: {out}"
        );
        // An https engine gets the token by reference.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tls = engine("trino");
        tls["http_scheme"] = "https".into();
        let end = exec
            .run_step(&pod, 0, "build", &tls, Duration::from_secs(20), tx)
            .await;
        assert!(matches!(end, StepEnd::Success), "{end:?}");
        let mut out = String::new();
        while let Ok((_, l)) = rx.try_recv() {
            out.push_str(&l);
            out.push('\n');
        }
        assert!(out.contains("DBT_ENV_SECRET_EGRET_ENGINE_TOKEN"), "{out}");
        assert!(
            !out.contains("SECRET-JWT"),
            "the token must not be in the profile: {out}"
        );
        // The profile is removed when the pod is.
        let (tx, _rx) = mpsc::unbounded_channel();
        let bad = exec
            .run_step(
                &pod,
                0,
                "build",
                &engine("{{ env_var('X') }}"),
                Duration::from_secs(20),
                tx,
            )
            .await;
        assert!(matches!(bad, StepEnd::Failed(_)), "{bad:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Write `bytes` to `path` with mode 0600 (set at creation, so there is no readable window).
async fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut f = o.open(path).await?;
    f.write_all(bytes).await?;
    f.flush().await
}

#[cfg(all(test, unix))]
mod private_file_tests {
    #[tokio::test]
    async fn the_env_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("egret-env-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(".env");
        super::write_private(&p, b"A=1").await.unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(mode, 0o600);
    }
}
