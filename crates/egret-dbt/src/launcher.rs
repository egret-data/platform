//! Starting and stopping the per-(user, project) session server.
//!
//! [`DbtSessionLauncher`] is the seam; [`SubprocessDbtLauncher`] (host directory, dev and tests)
//! is the first implementation, the Kubernetes one (PVC per (user, project), not owned by the
//! Pod) follows in P1a-5. The bearer is passed to the server in its environment, never in argv.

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
}

#[derive(Debug, Clone)]
pub struct Launched {
    /// Base URL egret reaches the session server on.
    pub endpoint: String,
    pub pod_ref: String,
    pub volume_ref: String,
}

#[async_trait]
pub trait DbtSessionLauncher: Send + Sync {
    async fn launch(&self, spec: &LaunchSpec) -> Result<Launched, String>;
    /// Stop the pod; the working copy stays. Idempotent.
    async fn stop(&self, pod_ref: &str) -> Result<(), String>;
    /// Whether a pod started by a previous egret process is still reachable after a restart.
    /// `false` for the subprocess launcher: its children are not adopted.
    fn survives_restart(&self) -> bool;
}

pub struct SubprocessDbtLauncher {
    command: Vec<String>,
    data_dir: PathBuf,
    start_timeout: Duration,
    children: Mutex<HashMap<String, Child>>,
}

impl SubprocessDbtLauncher {
    pub fn new(command: Vec<String>, data_dir: PathBuf, start_timeout: Duration) -> Self {
        Self {
            command,
            data_dir,
            start_timeout,
            children: Mutex::new(HashMap::new()),
        }
    }
}

/// Only characters that cannot climb out of `data_dir`.
fn safe_key(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[async_trait]
impl DbtSessionLauncher for SubprocessDbtLauncher {
    async fn launch(&self, spec: &LaunchSpec) -> Result<Launched, String> {
        if !safe_key(&spec.volume_key) {
            return Err("invalid volume key".into());
        }
        let (program, args) = self
            .command
            .split_first()
            .ok_or_else(|| "dbt.command is empty".to_string())?;
        let dir = self.data_dir.join(&spec.volume_key);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create working dir: {e}"))?;
        // Reserve a port; the server binds it right after we release it.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
            l.local_addr().map_err(|e| e.to_string())?.port()
        };
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &dir)
            .env("EGRET_DBT_PORT", port.to_string())
            .env("EGRET_DBT_TOKEN", &spec.bearer)
            .env("EGRET_DBT_WORKSPACE", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd
            .spawn()
            .map_err(|e| format!("cannot start session server: {e}"))?;
        let key = spec.session_id.to_string();
        let pod_ref = format!("{key}|{}", child.id().unwrap_or(0));
        self.children.lock().unwrap().insert(key.clone(), child);

        let deadline = tokio::time::Instant::now() + self.start_timeout;
        loop {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                return Ok(Launched {
                    endpoint: format!("http://127.0.0.1:{port}"),
                    pod_ref,
                    volume_ref: dir.display().to_string(),
                });
            }
            let exited = {
                let mut g = self.children.lock().unwrap();
                g.get_mut(&key).and_then(|c| c.try_wait().ok().flatten())
            };
            if let Some(status) = exited {
                self.children.lock().unwrap().remove(&key);
                return Err(format!("session server exited at start ({status})"));
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = self.stop(&pod_ref).await;
                return Err(format!(
                    "session server did not listen within {}s",
                    self.start_timeout.as_secs()
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn stop(&self, pod_ref: &str) -> Result<(), String> {
        let key = pod_ref.split('|').next().unwrap_or_default();
        let child = self.children.lock().unwrap().remove(key);
        if let Some(mut c) = child {
            crate::git::kill_group(c.id());
            let _ = c.kill().await;
            let _ = c.wait().await;
        }
        Ok(())
    }

    fn survives_restart(&self) -> bool {
        false
    }
}

/// Grants the user the personal schema on the engine and returns once the grant is effective.
/// The Ranger-backed implementation (perm grant plus policy-refresh wait) is wired in a later
/// step; without one, session start is refused rather than faked.
#[async_trait]
pub trait PersonalSchemaProvisioner: Send + Sync {
    async fn provision(&self, req: &ProvisionRequest) -> Result<(), String>;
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
        // Listens on EGRET_DBT_PORT, writes the token it was given into its working dir, and
        // forks a sleeper so the group kill has something to prove.
        let script = "import os,socket,subprocess,time\n\
            open(os.environ['EGRET_DBT_WORKSPACE']+'/seen','w').write(os.environ['EGRET_DBT_TOKEN'])\n\
            p=subprocess.Popen(['sleep','300'])\n\
            open(os.environ['EGRET_DBT_WORKSPACE']+'/child','w').write(str(p.pid))\n\
            s=socket.socket(); s.bind(('127.0.0.1',int(os.environ['EGRET_DBT_PORT']))); s.listen()\n\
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
        };
        let got = l.launch(&spec).await.expect("launch");
        let wd = dir.join("ws-proj-user");
        assert_eq!(std::fs::read_to_string(wd.join("seen")).unwrap(), "tok-123");
        assert!(got.endpoint.starts_with("http://127.0.0.1:"));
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
        };
        let err = l.launch(&spec).await.unwrap_err();
        assert!(err.contains("did not listen"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }
}
