//! R1.5 PR 5: the `script.container` step. It runs a container of an image the workspace allows,
//! through [`ScriptRunPort`], for the shell `commands` the author wrote.
//!
//! What the container is and is not given:
//! - **No network**, enforced by the runner; a runner that cannot enforce it refuses.
//! - **No credential of ours**: not the environment's warehouse credential, not the run-as
//!   principal's token. Only `env`, where a value may call `{{ secret('NAME') }}` (the author
//!   needs `workflow:use_secrets` for that, checked when the file is validated and released).
//! - The container is **removed** whatever happened, and **killed when the step stops**: a cancel
//!   or the timeout drops the future of [`ScriptContainerStep::run`], and the guard in it asks the
//!   runner to kill that container.
//! - What it prints is kept only as the last lines, with secret values masked.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use egret_core::WorkspaceContext;
use egret_dbt_api::ports::{ScriptRefusal, ScriptRun, ScriptRunError, ScriptRunPort};
use egret_dbt_api::{
    issue_codes as code, DbtPipelineIssue, DbtPipelineSpec, DbtPipelineStepDto, DbtStepKind,
    DbtStepType,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::pipeline_spec::step_issue;
use crate::routes::DbtState;
use crate::step_exec::{StepCtx, StepExecutor, StepOutput, StepSecrets};
use crate::step_http::{parse_call, secret_names};
use crate::DBT_PIPELINE_SCRIPT;

const MAX_COMMANDS: usize = 50;
const MAX_COMMANDS_BYTES: usize = 64 * 1024;
const MAX_ENV: usize = 32;
const MAX_ENV_VALUE: usize = 8 * 1024;
/// What of the container's output goes into the step's outputs.
const OUTPUT_TAIL_BYTES: usize = 4 * 1024;

pub struct ScriptContainerStep {
    pub port: Arc<dyn ScriptRunPort>,
    pub secrets: Arc<dyn StepSecrets>,
}

/// `text` with each `secret('NAME')` replaced by its value. `Err` names the secret, never a value.
async fn fill(text: &str, ws: Uuid, secrets: &dyn StepSecrets) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        match parse_call(&after[..end]) {
            Some(name) => out.push_str(
                &secrets
                    .value(ws, name)
                    .await
                    .ok_or_else(|| format!("secret '{name}' was not found"))?,
            ),
            None => out.push_str(&rest[start..start + 2 + end + 2]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn env_name_ok(k: &str) -> bool {
    let mut c = k.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && k.len() <= 64
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The pure checks of the params of a `script.container` step.
pub fn check_params(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    let mut bad = |path: &str, why: &str| {
        errors.push(step_issue(
            i,
            s,
            &format!("params.{path}"),
            code::PARAM_INVALID,
            why.to_string(),
        ))
    };
    match s.params.get("image").and_then(Value::as_str) {
        None => bad("image", "image is required"),
        Some(img) => {
            if img.contains("{{") {
                bad("image", "the image cannot hold a template or a secret")
            } else if let Some(why) = egret_workflow_image_problem(img) {
                bad("image", &format!("not an image reference: {why}"))
            }
        }
    }
    match s.params.get("commands").and_then(Value::as_array) {
        Some(c)
            if !c.is_empty()
                && c.len() <= MAX_COMMANDS
                && c.iter()
                    .all(|v| v.as_str().is_some_and(|t| !t.trim().is_empty()))
                && c.iter()
                    .filter_map(Value::as_str)
                    .map(str::len)
                    .sum::<usize>()
                    <= MAX_COMMANDS_BYTES => {}
        _ => bad(
            "commands",
            "commands is 1 to 50 non-empty lines of at most 64 KiB in all",
        ),
    }
    match s.params.get("env") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m))
            if m.len() <= MAX_ENV
                && m.iter().all(|(k, v)| {
                    env_name_ok(k) && v.as_str().is_some_and(|v| v.len() <= MAX_ENV_VALUE)
                }) => {}
        Some(_) => bad(
            "env",
            "env is an object of at most 32 text values; names are letters, digits and _",
        ),
    }
}

/// Just the well-formedness half of the image rule (no allowlist): the same function the
/// Workflows gate uses, restated here so `egret-dbt` need not depend on `egret-workflow`.
fn egret_workflow_image_problem(image: &str) -> Option<&'static str> {
    let first = image.chars().next()?;
    if first == '-' {
        return Some("it starts with '-'");
    }
    if !(first.is_ascii_alphanumeric() || first == '[') {
        return Some("it must start with a letter or digit");
    }
    if !image
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._:/@+-[]".contains(c))
    {
        return Some("it holds a character no image reference holds");
    }
    None
}

/// The findings about `script.container` steps that need the workspace: the author must hold
/// `pipeline:script` (and `workflow:use_secrets` when a step calls `secret()`), this server must
/// have a container runner with the feature on, and the image must be on the allowlist.
pub async fn script_issues(
    st: &DbtState,
    ctx: &WorkspaceContext,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let mut out = Vec::new();
    let steps: Vec<(usize, &DbtPipelineStepDto)> = spec
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.step_type == DbtStepType::ScriptContainer)
        .collect();
    if steps.is_empty() {
        return out;
    }
    let may_script = egret_core::authz::require(&*st.pdp, ctx, DBT_PIPELINE_SCRIPT)
        .await
        .is_ok();
    let may_secrets = egret_core::authz::require(&*st.pdp, ctx, "workflow:use_secrets")
        .await
        .is_ok();
    for (i, s) in steps {
        if !may_script {
            out.push(step_issue(
                i,
                s,
                "type",
                code::SCRIPT_DISABLED,
                format!("script.container needs {}", DBT_PIPELINE_SCRIPT),
            ));
            continue;
        }
        let uses_secret = s
            .params
            .get("env")
            .and_then(Value::as_object)
            .is_some_and(|m| {
                m.values()
                    .filter_map(Value::as_str)
                    .any(|v| !secret_names(v).is_empty())
            });
        if uses_secret && !may_secrets {
            out.push(step_issue(
                i,
                s,
                "params.env",
                code::SECRET_NOT_PERMITTED,
                "calling secret() needs workflow:use_secrets".into(),
            ));
        }
        let Some(port) = &st.script else {
            out.push(step_issue(
                i,
                s,
                "type",
                code::SCRIPT_DISABLED,
                "this server has no container runner".into(),
            ));
            continue;
        };
        let Some(image) = s.params.get("image").and_then(Value::as_str) else {
            continue; // `check_params` already said so
        };
        if image.contains("{{") || egret_workflow_image_problem(image).is_some() {
            continue;
        }
        match port.gate(ctx.workspace_id.0, image).await {
            Ok(Ok(())) => {}
            Ok(Err(ScriptRefusal::ImageNotAllowed(why))) => out.push(step_issue(
                i,
                s,
                "params.image",
                code::IMAGE_NOT_ALLOWED,
                why,
            )),
            Ok(Err(r)) => out.push(step_issue(
                i,
                s,
                "type",
                code::SCRIPT_DISABLED,
                refusal_text(&r).into(),
            )),
            Err(_) => {} // our own outage: the run asks again
        }
    }
    out
}

fn refusal_text(r: &ScriptRefusal) -> &'static str {
    match r {
        ScriptRefusal::FeatureDisabled => {
            "the workflow_containers feature is off for this workspace"
        }
        ScriptRefusal::NoRunner => "this server has no container runner",
        ScriptRefusal::ImageNotAllowed(_) => "the image is not on the allowlist",
        ScriptRefusal::NetworkNotEnforceable => {
            "this container runner cannot cut a container off the network, so it does not run it"
        }
    }
}

fn line(s: &str) -> String {
    s.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = s.len() - max;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    s[cut..].to_string()
}

/// Kills the container when the step's future is dropped before the container's end.
struct KillOnDrop {
    port: Arc<dyn ScriptRunPort>,
    workspace: Uuid,
    run: Uuid,
    step: String,
    attempt: i32,
    armed: bool,
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (port, ws, run, step, attempt) = (
            self.port.clone(),
            self.workspace,
            self.run,
            std::mem::take(&mut self.step),
            self.attempt,
        );
        h.spawn(async move { port.kill(ws, run, &step, attempt).await });
    }
}

#[async_trait]
impl StepExecutor for ScriptContainerStep {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Script
    }

    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::ScriptContainer
    }

    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let p = &ctx.params;
        let image = p.get("image").and_then(Value::as_str).unwrap_or_default();
        let commands: Vec<String> = p
            .get("commands")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        if image.is_empty() || commands.is_empty() {
            return StepOutput::Failed("image and commands are required".into());
        }
        match self.port.gate(ctx.workspace, image).await {
            Ok(Ok(())) => {}
            Ok(Err(ScriptRefusal::ImageNotAllowed(_))) => {
                return StepOutput::Failed(format!(
                    "{}: the image is not allowed",
                    code::IMAGE_NOT_ALLOWED
                ))
            }
            Ok(Err(r)) => {
                return StepOutput::Failed(format!(
                    "{}: {}",
                    code::SCRIPT_DISABLED,
                    refusal_text(&r)
                ))
            }
            Err(_) => return StepOutput::Failed("could not check the image".into()),
        }
        let mut env = BTreeMap::new();
        let mut secret_env = BTreeMap::new();
        if let Some(m) = p.get("env").and_then(Value::as_object) {
            for (k, v) in m {
                let Some(v) = v.as_str() else { continue };
                if secret_names(v).is_empty() {
                    env.insert(k.clone(), v.to_string());
                } else {
                    match fill(v, ctx.workspace, &*self.secrets).await {
                        Ok(filled) => {
                            secret_env.insert(k.clone(), filled);
                        }
                        Err(why) => return StepOutput::Failed(why),
                    }
                }
            }
        }
        let masks: Vec<String> = secret_env.values().cloned().collect();
        let mask = |mut s: String| {
            for v in masks.iter().filter(|v| !v.is_empty()) {
                s = s.replace(v.as_str(), "***");
            }
            s
        };
        let req = ScriptRun {
            workspace: ctx.workspace,
            run: ctx.run,
            step_id: ctx.step_id.clone(),
            attempt: ctx.attempt,
            image: image.to_string(),
            commands,
            env,
            secret_env,
        };
        let mut guard = KillOnDrop {
            port: self.port.clone(),
            workspace: ctx.workspace,
            run: ctx.run,
            step: ctx.step_id.clone(),
            attempt: ctx.attempt,
            armed: true,
        };
        let res = self.port.run(&req).await;
        guard.armed = false;
        match res {
            Err(ScriptRunError::Refused(ScriptRefusal::ImageNotAllowed(_))) => StepOutput::Failed(
                format!("{}: the image is not allowed", code::IMAGE_NOT_ALLOWED),
            ),
            Err(ScriptRunError::Refused(r)) => {
                StepOutput::Failed(format!("{}: {}", code::SCRIPT_DISABLED, refusal_text(&r)))
            }
            Err(ScriptRunError::Failed(why)) => StepOutput::Failed(mask(line(&why))),
            Ok(r) if r.exit_code != 0 => StepOutput::Failed(mask(format!(
                "the container exited with code {}: {}",
                r.exit_code,
                line(&r.log_tail)
            ))),
            Ok(r) => StepOutput::Success(json!({
                "exit_code": r.exit_code,
                "lines": r.lines,
                "log_tail": mask(tail(&r.log_tail, OUTPUT_TAIL_BYTES)),
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_dbt_api::ports::ScriptResult;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Default)]
    struct FakePort {
        gate: Mutex<Option<ScriptRefusal>>,
        runs: Mutex<Vec<ScriptRun>>,
        kills: Mutex<Vec<(Uuid, String, i32)>>,
        answer: Mutex<Option<Result<ScriptResult, ScriptRunError>>>,
        /// `run` never returns: the container is still going when the step is stopped.
        hang: bool,
    }

    #[async_trait]
    impl ScriptRunPort for FakePort {
        async fn gate(&self, _: Uuid, _: &str) -> egret_core::Result<Result<(), ScriptRefusal>> {
            Ok(match self.gate.lock().unwrap().clone() {
                Some(r) => Err(r),
                None => Ok(()),
            })
        }
        async fn run(&self, req: &ScriptRun) -> Result<ScriptResult, ScriptRunError> {
            self.runs.lock().unwrap().push(req.clone());
            if self.hang {
                std::future::pending::<()>().await;
            }
            self.answer
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(Ok(ScriptResult {
                    exit_code: 0,
                    log_tail: "done".into(),
                    lines: 1,
                }))
        }
        async fn kill(&self, _: Uuid, run: Uuid, step: &str, attempt: i32) {
            self.kills.lock().unwrap().push((run, step.into(), attempt));
        }
    }

    struct Secrets(HashMap<String, String>);
    #[async_trait]
    impl StepSecrets for Secrets {
        async fn value(&self, _: Uuid, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
    }

    fn step(port: Arc<FakePort>) -> ScriptContainerStep {
        ScriptContainerStep {
            port,
            secrets: Arc::new(Secrets([("tok".to_string(), "s3cr3t".to_string())].into())),
        }
    }

    fn ctx(params: Value) -> StepCtx {
        StepCtx {
            workspace: Uuid::from_u128(1),
            environment: Uuid::from_u128(2),
            run: Uuid::from_u128(3),
            step_id: "load".into(),
            attempt: 1,
            principal: "svc:x".into(),
            release: None,
            params,
            timeout: Duration::from_secs(600),
        }
    }

    fn params() -> Value {
        json!({"image": "python:3.12", "commands": ["echo hi"],
               "env": {"PLAIN": "a", "TOK": "{{ secret('tok') }}"}, "timeout_s": 600})
    }

    #[tokio::test]
    async fn only_declared_secrets_are_passed_and_apart_from_plain_values() {
        let port = Arc::new(FakePort::default());
        let out = step(port.clone()).run(&ctx(params())).await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
        let runs = port.runs.lock().unwrap();
        assert_eq!(runs[0].env.len(), 1);
        assert_eq!(runs[0].env["PLAIN"], "a");
        assert_eq!(runs[0].secret_env["TOK"], "s3cr3t");
        // Nothing of the platform's: no principal, token or warehouse variable.
        let all: String = format!("{:?}{:?}", runs[0].env, runs[0].secret_env);
        assert!(!all.contains("svc:") && !all.to_lowercase().contains("token="));
    }

    #[tokio::test]
    async fn a_missing_secret_fails_the_step_without_a_value_and_runs_nothing() {
        let port = Arc::new(FakePort::default());
        let p = json!({"image": "python:3.12", "commands": ["x"],
                       "env": {"K": "{{ secret('nope') }}"}, "timeout_s": 600});
        let out = step(port.clone()).run(&ctx(p)).await;
        assert_eq!(
            out,
            StepOutput::Failed("secret 'nope' was not found".into())
        );
        assert!(port.runs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_runners_refusals_are_the_issue_codes() {
        for (r, want) in [
            (
                ScriptRefusal::ImageNotAllowed("python:3.12 is not allowed".into()),
                "image_not_allowed",
            ),
            (ScriptRefusal::FeatureDisabled, "script_disabled"),
            (ScriptRefusal::NetworkNotEnforceable, "script_disabled"),
        ] {
            let port = Arc::new(FakePort {
                gate: Mutex::new(Some(r)),
                ..Default::default()
            });
            let StepOutput::Failed(why) = step(port.clone()).run(&ctx(params())).await else {
                panic!("expected a failure")
            };
            assert!(why.starts_with(want), "{why}");
            assert!(port.runs.lock().unwrap().is_empty(), "nothing ran");
        }
    }

    #[tokio::test]
    async fn an_exit_code_fails_the_step_and_a_secret_the_container_printed_is_masked() {
        let port = Arc::new(FakePort::default());
        *port.answer.lock().unwrap() = Some(Ok(ScriptResult {
            exit_code: 3,
            log_tail: "boom with s3cr3t inside".into(),
            lines: 1,
        }));
        let StepOutput::Failed(why) = step(port).run(&ctx(params())).await else {
            panic!("expected a failure")
        };
        assert!(why.contains("code 3") && !why.contains("s3cr3t"), "{why}");
    }

    #[tokio::test]
    async fn a_cancel_or_a_timeout_kills_the_container() {
        let port = Arc::new(FakePort {
            hang: true,
            ..Default::default()
        });
        let s = step(port.clone());
        let c = ctx(params());
        // The runner drops the future, as the cancel and the timeout do.
        let out = tokio::time::timeout(Duration::from_millis(50), s.run(&c)).await;
        assert!(out.is_err(), "the step was still running");
        for _ in 0..50 {
            if !port.kills.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *port.kills.lock().unwrap(),
            [(Uuid::from_u128(3), "load".to_string(), 1)]
        );
    }

    #[tokio::test]
    async fn a_finished_step_does_not_kill_anything() {
        let port = Arc::new(FakePort::default());
        step(port.clone()).run(&ctx(params())).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(port.kills.lock().unwrap().is_empty());
    }

    #[test]
    fn params_are_checked_before_a_run() {
        use egret_dbt_api::DbtPipelineStepDto;
        let mk = |p: Value| DbtPipelineStepDto {
            id: "s".into(),
            label: None,
            step_type: DbtStepType::ScriptContainer,
            params: p,
            after: vec![],
            on_failure: Default::default(),
            retry: None,
            publish_assets: vec![],
        };
        let bad = |p: Value| {
            let mut e = Vec::new();
            check_params(&mut e, 0, &mk(p));
            e.into_iter().map(|i| i.path).collect::<Vec<_>>()
        };
        assert!(bad(params()).is_empty());
        assert_eq!(bad(json!({"commands": ["x"]})), ["steps[0].params.image"]);
        assert_eq!(
            bad(json!({"image": "--privileged", "commands": ["x"]})),
            ["steps[0].params.image"]
        );
        assert_eq!(
            bad(json!({"image": "{{ x }}", "commands": ["x"]})),
            ["steps[0].params.image"]
        );
        assert_eq!(
            bad(json!({"image": "a", "commands": []})),
            ["steps[0].params.commands"]
        );
        assert_eq!(
            bad(json!({"image": "a", "commands": ["x"], "env": {"1BAD": "v"}})),
            ["steps[0].params.env"]
        );
    }
}
