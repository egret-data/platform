//! R1.5 PR 5: runs the container of a pipeline `script.container` step on the Workflows engine's
//! container runner, through [`ScriptRunPort`].
//!
//! The step is not a workflow task, so none of the task machinery is used: no execution, no
//! `task_runs` row, no log table. What it shares with a Workflows script task is the gate (the
//! workspace feature `workflow_containers` and the image allowlist, [`gate::check`]) and the
//! runner. What differs, on purpose:
//!
//! - **No network.** `RunnerSpec::network_none` is always set. The Docker runner passes
//!   `--network none`; a runner that cannot enforce it (Kubernetes) refuses, so the container
//!   never runs with the network open.
//! - **`delete` is always true**: the container is removed whatever happened.
//! - **No ambient credential.** Only `env` and `secret_env` of the request reach the container;
//!   the secrets go through the runner's secure channel (`--env-file`) and are masked in what it
//!   prints, before the lines are kept.
//!
//! A container is addressed by (run, step, attempt): the same identity names it for `run` and
//! for `kill`, which is how a cancel finds it without a handle.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use egret_config::PluginConfigurations;
use egret_core::Result;
use egret_dbt_api::ports::{ScriptRefusal, ScriptResult, ScriptRun, ScriptRunError, ScriptRunPort};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::logs::{LogLimits, LogLine, RunIdentity, RunLog};
use crate::scripts::{gate, RunnerKind, RunnerSpec};
use crate::worker::commands::{NoObserver, TaskCommands, TaskRunner};
use crate::worker::handlers::script::FeatureState;
use crate::worker::handlers::LogSink;
use crate::worker::TaskInput;

/// The type id the synthetic task carries (nothing dispatches on it).
const TYPE_ID: &str = "egret.dbt.script.container";
/// What of the container's output is kept for the step's error and outputs.
const TAIL_LINES: usize = 40;
const TAIL_BYTES: usize = 8 * 1024;

pub struct ScriptStepRunner {
    runner: Arc<dyn TaskRunner>,
    kind: RunnerKind,
    features: Arc<dyn FeatureState>,
    plugin_configurations: PluginConfigurations,
}

static INSTALLED: OnceLock<Arc<ScriptStepRunner>> = OnceLock::new();

/// Set once by `runtime::handlers_for` when a container runner is configured.
pub(crate) fn install(r: Arc<ScriptStepRunner>) {
    let _ = INSTALLED.set(r);
}

/// The step runner of this process, `None` while `workflow.container_runner = none`.
pub fn current() -> Option<Arc<ScriptStepRunner>> {
    INSTALLED.get().cloned()
}

impl ScriptStepRunner {
    pub fn new(
        runner: Arc<dyn TaskRunner>,
        kind: RunnerKind,
        features: Arc<dyn FeatureState>,
        plugin_configurations: PluginConfigurations,
    ) -> Self {
        Self {
            runner,
            kind,
            features,
            plugin_configurations,
        }
    }

    fn spec(&self) -> RunnerSpec {
        RunnerSpec {
            delete: true,
            network_none: true,
            ..RunnerSpec::defaults(self.kind)
        }
    }

    /// One task identity per (run, step): the container's name comes from it and the attempt.
    fn task(&self, workspace: Uuid, run: Uuid, step: &str, attempt: i32, log: RunLog) -> TaskInput {
        let digest = Sha256::digest(format!("{run}/{step}").as_bytes());
        let mut b = [0u8; 16];
        b.copy_from_slice(&digest[..16]);
        TaskInput {
            workspace_id: workspace,
            execution_id: run,
            run_id: Uuid::from_bytes(b),
            task_id: step.to_string(),
            type_id: TYPE_ID.to_string(),
            value: None,
            attempt: usize::try_from(attempt).unwrap_or(1).max(1),
            spec: serde_json::Value::Null,
            render: Default::default(),
            timeout: None,
            working_dir: None,
            principal: None,
            claimed_at: chrono::Utc::now(),
            log,
        }
    }

    fn identity(workspace: Uuid, run: Uuid, step: &str, attempt: i32) -> RunIdentity {
        RunIdentity {
            workspace_id: workspace,
            execution_id: run,
            task_run_id: run,
            task_id: step.to_string(),
            attempt: attempt.saturating_sub(1).max(0),
        }
    }

    async fn refusal(
        &self,
        workspace: Uuid,
        image: &str,
    ) -> Result<std::result::Result<(), ScriptRefusal>> {
        let enabled = self.features.containers_enabled(workspace).await?;
        Ok(
            match gate::check(&gate::GateInput {
                feature_enabled: enabled,
                image,
                runner: self.kind,
                plugin_configurations: &self.plugin_configurations,
            }) {
                Ok(()) => Ok(()),
                Err(gate::GateRefusal::FeatureDisabled) => Err(ScriptRefusal::FeatureDisabled),
                Err(other) => Err(ScriptRefusal::ImageNotAllowed(other.to_string())),
            },
        )
    }
}

/// Keeps the last lines the container printed (already masked by the [`RunLog`] in front of it).
#[derive(Debug, Default)]
struct TailSink {
    lines: Mutex<(VecDeque<String>, usize)>,
}

#[async_trait]
impl LogSink for TailSink {
    async fn write(&self, line: LogLine) {
        let mut g = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        g.1 += 1;
        g.0.push_back(line.message);
        while g.0.len() > TAIL_LINES {
            g.0.pop_front();
        }
    }
}

impl TailSink {
    fn tail(&self) -> (String, usize) {
        let g = self.lines.lock().unwrap_or_else(|p| p.into_inner());
        let mut s = g.0.iter().cloned().collect::<Vec<_>>().join("\n");
        if s.len() > TAIL_BYTES {
            let mut cut = s.len() - TAIL_BYTES;
            while !s.is_char_boundary(cut) {
                cut += 1;
            }
            s = s[cut..].to_string();
        }
        (s, g.1)
    }
}

fn mask(mut s: String, values: &[String]) -> String {
    for v in values.iter().filter(|v| !v.is_empty()) {
        s = s.replace(v.as_str(), "***");
    }
    s
}

#[async_trait]
impl ScriptRunPort for ScriptStepRunner {
    async fn gate(
        &self,
        workspace: Uuid,
        image: &str,
    ) -> Result<std::result::Result<(), ScriptRefusal>> {
        self.refusal(workspace, image).await
    }

    async fn run(&self, req: &ScriptRun) -> std::result::Result<ScriptResult, ScriptRunError> {
        match self.refusal(req.workspace, &req.image).await {
            Ok(Ok(())) => {}
            Ok(Err(r)) => return Err(ScriptRunError::Refused(r)),
            Err(e) => return Err(ScriptRunError::Failed(format!("the gate: {e}"))),
        }
        // Fail closed here too, so a refusal is the same for every runner and a test can drive it.
        if self.kind != RunnerKind::Docker {
            return Err(ScriptRunError::Refused(
                ScriptRefusal::NetworkNotEnforceable,
            ));
        }
        let masks: Vec<String> = req.secret_env.values().cloned().collect();
        let sink = Arc::new(TailSink::default());
        let log = RunLog::new(
            Self::identity(req.workspace, req.run, &req.step_id, req.attempt),
            sink.clone(),
            LogLimits::default(),
        )
        .masked(&masks);
        let task = self.task(req.workspace, req.run, &req.step_id, req.attempt, log);
        let commands = TaskCommands {
            container_image: req.image.clone(),
            commands: req.commands.clone(),
            env: req.env.clone(),
            secret_env: req.secret_env.clone(),
            secret_masks: masks.clone(),
            ..Default::default()
        };
        let spec = self.spec();
        let out = self.runner.run(&task, &commands, &spec, &NoObserver).await;
        // The container is removed whatever happened; a failure to remove it is the sweep's.
        let _ = self.runner.release(&task, &spec).await;
        task.log.finish().await;
        let (log_tail, lines) = sink.tail();
        match out {
            Err(e) => Err(ScriptRunError::Failed(mask(
                first_line(&e.to_string()),
                &masks,
            ))),
            Ok(r) => match r.failure {
                Some(why) => Err(ScriptRunError::Failed(mask(first_line(&why), &masks))),
                None => Ok(ScriptResult {
                    exit_code: r.exit_code,
                    log_tail: mask(log_tail, &masks),
                    lines,
                }),
            },
        }
    }

    async fn kill(&self, workspace: Uuid, run: Uuid, step_id: &str, attempt: i32) {
        let log = RunLog::discard();
        let task = self.task(workspace, run, step_id, attempt, log);
        let spec = self.spec();
        if let Err(e) = self
            .runner
            .cancel(&task, std::time::Duration::ZERO, &spec)
            .await
        {
            tracing::warn!(%run, step = %step_id, "killing a script step's container: {e}");
        }
        let _ = self.runner.release(&task, &spec).await;
    }
}

fn first_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    l.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::commands::{CommandsResult, LineObserver};
    use crate::worker::handlers::script::FixedFeatureState;
    use egret_config::{PluginConfiguration, PluginConfigurationValues};
    use tokio::sync::Mutex as AsyncMutex;

    /// Records what the runner was asked, prints `says` through the task's own log (the way the
    /// real runners do) and answers `exit`.
    #[derive(Debug, Default)]
    struct Fake {
        specs: AsyncMutex<Vec<RunnerSpec>>,
        runs: AsyncMutex<Vec<TaskCommands>>,
        cancels: AsyncMutex<Vec<String>>,
        releases: AsyncMutex<Vec<String>>,
        says: Vec<String>,
        exit: i32,
    }

    #[async_trait]
    impl TaskRunner for Fake {
        async fn run(
            &self,
            task: &TaskInput,
            commands: &TaskCommands,
            spec: &RunnerSpec,
            _o: &dyn LineObserver,
        ) -> Result<CommandsResult> {
            self.specs.lock().await.push(spec.clone());
            self.runs.lock().await.push(commands.clone());
            for l in &self.says {
                task.log.line(crate::logs::LogLevel::Info, l).await;
            }
            Ok(CommandsResult {
                exit_code: self.exit,
                ..Default::default()
            })
        }
        async fn adopt(
            &self,
            _: &TaskInput,
            _: &TaskCommands,
            _: &RunnerSpec,
            _: &dyn LineObserver,
        ) -> Result<Option<CommandsResult>> {
            Ok(None)
        }
        async fn cancel(
            &self,
            task: &TaskInput,
            grace: std::time::Duration,
            _: &RunnerSpec,
        ) -> Result<()> {
            assert_eq!(grace, std::time::Duration::ZERO, "a kill does not wait");
            self.cancels
                .lock()
                .await
                .push(crate::worker::commands::container_name(task));
            Ok(())
        }
        async fn release(&self, task: &TaskInput, _: &RunnerSpec) -> Result<()> {
            self.releases
                .lock()
                .await
                .push(crate::worker::commands::container_name(task));
            Ok(())
        }
    }

    fn allow(images: &[&str]) -> PluginConfigurations {
        PluginConfigurations(vec![PluginConfiguration {
            r#type: RunnerKind::Docker.fqcn().to_string(),
            values: PluginConfigurationValues {
                allowed_images: Some(images.iter().map(|s| s.to_string()).collect()),
                allowed_types: None,
            },
        }])
    }

    fn step_runner(
        fake: Arc<Fake>,
        kind: RunnerKind,
        feature: bool,
        images: &[&str],
    ) -> ScriptStepRunner {
        ScriptStepRunner::new(
            fake,
            kind,
            Arc::new(FixedFeatureState(feature)),
            allow(images),
        )
    }

    fn req(image: &str) -> ScriptRun {
        ScriptRun {
            workspace: Uuid::from_u128(1),
            run: Uuid::from_u128(2),
            step_id: "load".into(),
            attempt: 1,
            image: image.into(),
            commands: vec!["echo hi".into()],
            env: Default::default(),
            secret_env: Default::default(),
        }
    }

    #[tokio::test]
    async fn an_image_off_the_allowlist_is_refused_and_nothing_runs() {
        let fake = Arc::new(Fake::default());
        let r = step_runner(fake.clone(), RunnerKind::Docker, true, &["python:*"]);
        let got = r.run(&req("evil/miner:1")).await.unwrap_err();
        assert!(matches!(
            got,
            ScriptRunError::Refused(ScriptRefusal::ImageNotAllowed(_))
        ));
        assert!(
            fake.runs.lock().await.is_empty(),
            "no container was created"
        );
        // A flag-shaped image is not an image, whatever the pattern says.
        let r = step_runner(fake.clone(), RunnerKind::Docker, true, &["*"]);
        assert!(r.run(&req("--privileged")).await.is_err());
        assert!(fake.runs.lock().await.is_empty());
    }

    #[tokio::test]
    async fn the_feature_off_refuses_even_an_allowed_image() {
        let fake = Arc::new(Fake::default());
        let r = step_runner(fake.clone(), RunnerKind::Docker, false, &["*"]);
        assert_eq!(
            r.run(&req("python:3.12")).await.unwrap_err(),
            ScriptRunError::Refused(ScriptRefusal::FeatureDisabled)
        );
        assert_eq!(
            r.gate(Uuid::from_u128(1), "python:3.12").await.unwrap(),
            Err(ScriptRefusal::FeatureDisabled)
        );
        assert!(fake.runs.lock().await.is_empty());
    }

    #[tokio::test]
    async fn the_container_gets_no_network_and_is_deleted() {
        let fake = Arc::new(Fake::default());
        let r = step_runner(fake.clone(), RunnerKind::Docker, true, &["python:*"]);
        let got = r.run(&req("python:3.12")).await.unwrap();
        assert_eq!(got.exit_code, 0);
        let specs = fake.specs.lock().await;
        assert!(specs[0].network_none, "network none is always set");
        assert!(specs[0].delete, "delete is always true");
        assert_eq!(fake.releases.lock().await.len(), 1, "removed after the run");
    }

    #[tokio::test]
    async fn a_runner_that_cannot_cut_the_network_does_not_run_the_container() {
        let fake = Arc::new(Fake::default());
        let mut allowed = allow(&["*"]);
        allowed.0[0].r#type = RunnerKind::Kubernetes.fqcn().to_string();
        let r = ScriptStepRunner::new(
            fake.clone(),
            RunnerKind::Kubernetes,
            Arc::new(FixedFeatureState(true)),
            allowed,
        );
        assert_eq!(
            r.run(&req("python:3.12")).await.unwrap_err(),
            ScriptRunError::Refused(ScriptRefusal::NetworkNotEnforceable)
        );
        assert!(fake.runs.lock().await.is_empty());
    }

    #[tokio::test]
    async fn a_secret_is_in_the_secure_channel_and_masked_in_what_is_kept() {
        let fake = Arc::new(Fake {
            says: vec!["token is s3cr3t-value ok".into(), "second line".into()],
            ..Default::default()
        });
        let r = step_runner(fake.clone(), RunnerKind::Docker, true, &["*"]);
        let mut rq = req("python:3.12");
        rq.env.insert("PLAIN".into(), "visible".into());
        rq.secret_env.insert("TOK".into(), "s3cr3t-value".into());
        let got = r.run(&rq).await.unwrap();
        assert!(!got.log_tail.contains("s3cr3t-value"), "{}", got.log_tail);
        assert!(got.log_tail.contains("token is "), "{}", got.log_tail);
        let runs = fake.runs.lock().await;
        assert_eq!(runs[0].secret_env["TOK"], "s3cr3t-value");
        assert!(!runs[0].env.contains_key("TOK"), "never in the plain env");
        assert_eq!(runs[0].env["PLAIN"], "visible");
        assert!(
            !format!("{rq:?}").contains("s3cr3t-value"),
            "Debug hides values"
        );
    }

    #[tokio::test]
    async fn kill_cancels_and_removes_the_container_the_run_named() {
        let fake = Arc::new(Fake::default());
        let r = step_runner(fake.clone(), RunnerKind::Docker, true, &["*"]);
        r.run(&req("python:3.12")).await.unwrap();
        r.kill(Uuid::from_u128(1), Uuid::from_u128(2), "load", 1)
            .await;
        {
            let cancels = fake.cancels.lock().await;
            let releases = fake.releases.lock().await;
            assert_eq!(cancels.len(), 1);
            assert_eq!(cancels[0], releases[0], "the same container as the run's");
        }
        // A step of the same run is another container.
        r.kill(Uuid::from_u128(1), Uuid::from_u128(2), "other", 1)
            .await;
        let cancels = fake.cancels.lock().await;
        assert_ne!(cancels[0], cancels[1]);
    }
}
