//! KI-114: a flow's `checks:`, evaluated once when an execution is created
//! (Kestra's `Check`, `core/models/flows/check/Check.java`).
//!
//! A check PASSES when its `when` renders truthy (the predicate `If`, `runIf:`
//! and `sla:` use, [`crate::executor::is_truthy`]). A failing check applies its
//! `behavior`:
//!
//! - `BLOCK_EXECUTION` (the default): the start is refused. The API answers 400
//!   with the message; a schedule tick or a Flow-trigger event is logged and
//!   skipped (the trigger stays armed); a `Subflow` child fails its parent's
//!   run. No execution row is written.
//! - `FAIL_EXECUTION`: the execution is created `CREATED -> FAILED` with no task
//!   run, and the message is written to its logs at ERROR.
//! - `CREATE_EXECUTION`: the execution is created and runs; the message is
//!   written to its logs (at the level of the check's own `style`).
//!
//! Several failing checks: the strongest behavior wins (block > fail > create),
//! and a block lists every failing message.
//!
//! **A `when` that cannot be evaluated fails CLOSED**: it blocks, whatever the
//! check's `behavior`. A guard that silently passes when it cannot be read is
//! not a guard; the author sees the render error and fixes the expression.
//!
//! The render context is the one a start's input check uses: `flow`, `vars` and
//! the checked `inputs`. SECRET inputs are readable by `when` but are bound as
//! `******` when rendering `message`, so a message cannot leak one into a
//! response or a log.
//!
//! Not evaluated on a replay or restart (they re-run an execution that was
//! already admitted) and not on a start that is born FAILED anyway.

use serde_json::{json, Value};

use crate::logs::LogLevel;
use crate::models::{Check, CheckBehavior, CheckStyle, Flow, InputType};
use crate::runners::env::{render_str, RenderContext};

/// One failing check, ready to log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub level: LogLevel,
    pub message: String,
}

/// What the flow's checks decided for one start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every check passed (or there are none).
    Pass,
    /// Refuse the start; the text is the failing messages, joined.
    Block(String),
    /// Create the execution FAILED; log these.
    Fail(Vec<Failure>),
    /// Create it normally; log these.
    Create(Vec<Failure>),
}

fn level_of(style: CheckStyle) -> LogLevel {
    match style {
        CheckStyle::Error => LogLevel::Error,
        CheckStyle::Warning => LogLevel::Warn,
        CheckStyle::Success | CheckStyle::Info => LogLevel::Info,
    }
}

fn context(flow: &Flow, inputs: &Value, mask_secrets: bool) -> RenderContext {
    let mut bound = inputs.clone();
    if mask_secrets {
        if let Value::Object(map) = &mut bound {
            for input in flow.inputs.iter().filter(|i| i.r#type == InputType::Secret) {
                if let Some(v) = map.get_mut(&input.id) {
                    *v = json!("******");
                }
            }
        }
    }
    let mut cx = RenderContext::new();
    cx.insert("flow", json!({"id": flow.id, "namespace": flow.namespace}));
    cx.insert(
        "vars",
        serde_json::to_value(&flow.variables).unwrap_or(Value::Null),
    );
    cx.insert("inputs", bound);
    cx
}

/// The message to show for `check`: its rendered `message`, or a default that
/// names the unrendered condition.
fn message_of(check: &Check, when_source: &str, flow: &Flow, inputs: &Value) -> String {
    match check.message.as_deref() {
        Some(m) => render_str(m, &context(flow, inputs, true)).unwrap_or_else(|_| m.to_string()),
        None => format!("check failed: {when_source}"),
    }
}

/// Evaluate `flow.checks` against the start's (checked) `inputs`.
pub fn evaluate(flow: &Flow, inputs: &Value) -> Verdict {
    if flow.checks.is_empty() {
        return Verdict::Pass;
    }
    let cx = context(flow, inputs, false);
    let mut blocks: Vec<String> = Vec::new();
    let mut fails: Vec<Failure> = Vec::new();
    let mut creates: Vec<Failure> = Vec::new();
    for (ix, check) in flow.checks.iter().enumerate() {
        let Some(when) = check.when.as_ref() else {
            blocks.push(format!(
                "check #{ix} could not be evaluated: `when` is missing"
            ));
            continue;
        };
        let rendered = match when.render(&cx) {
            Ok(r) => r,
            Err(_) => {
                // Never echo a SECRET input's value: re-render against the
                // masked context so any value the renderer quotes is `******`.
                // If the masked render succeeds, the failure depended on the
                // secret itself, so only a generic reason is reported.
                let why = match when.render(&context(flow, inputs, true)) {
                    Err(masked) => masked.to_string(),
                    Ok(_) => "render failed".to_string(),
                };
                blocks.push(format!(
                    "check #{ix} could not be evaluated: {why} (in `{}`)",
                    when.source()
                ));
                continue;
            }
        };
        if crate::executor::is_truthy(&rendered) {
            continue;
        }
        let message = message_of(check, when.source(), flow, inputs);
        match check.behavior {
            CheckBehavior::BlockExecution => blocks.push(message),
            CheckBehavior::FailExecution => fails.push(Failure {
                level: LogLevel::Error,
                message,
            }),
            CheckBehavior::CreateExecution => creates.push(Failure {
                level: level_of(check.style),
                message,
            }),
        }
    }
    if !blocks.is_empty() {
        Verdict::Block(blocks.join("; "))
    } else if !fails.is_empty() {
        Verdict::Fail(fails)
    } else if !creates.is_empty() {
        Verdict::Create(creates)
    } else {
        Verdict::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(checks: &str) -> Flow {
        crate::spec::parse(&format!(
            "id: f\nnamespace: a.b\ninputs:\n  - id: n\n    type: INT\n  - id: s\n    type: SECRET\n\
             checks:\n{checks}tasks:\n  - id: t\n    type: io.kestra.plugin.core.log.Log\n    message: x\n"
        ))
        .expect("fixture parses")
    }

    fn c(when: &str, message: &str, behavior: &str) -> String {
        format!("  - when: \"{when}\"\n    message: \"{message}\"\n    behavior: {behavior}\n")
    }

    #[test]
    fn a_truthy_when_passes_and_a_falsy_one_applies_its_behavior() {
        let f = flow(&c("{{ inputs.n > 1 }}", "small", "BLOCK_EXECUTION"));
        assert_eq!(evaluate(&f, &json!({"n": 2})), Verdict::Pass);
        assert_eq!(
            evaluate(&f, &json!({"n": 0})),
            Verdict::Block("small".into())
        );
    }

    #[test]
    fn the_default_behavior_is_block() {
        let f = flow("  - when: \"{{ false }}\"\n    message: m\n");
        assert_eq!(evaluate(&f, &json!({})), Verdict::Block("m".into()));
    }

    #[test]
    fn precedence_is_block_then_fail_then_create() {
        let all = [
            c("{{ false }}", "c", "CREATE_EXECUTION"),
            c("{{ false }}", "f", "FAIL_EXECUTION"),
        ]
        .concat();
        assert!(matches!(evaluate(&flow(&all), &json!({})), Verdict::Fail(v) if v.len() == 1));
        let with_block = [all, c("{{ false }}", "b", "BLOCK_EXECUTION")].concat();
        assert_eq!(
            evaluate(&flow(&with_block), &json!({})),
            Verdict::Block("b".into())
        );
    }

    #[test]
    fn an_unrenderable_when_blocks_even_under_create() {
        let f = flow(&c("{{ inputs.nope.x }}", "m", "CREATE_EXECUTION"));
        assert!(
            matches!(evaluate(&f, &json!({})), Verdict::Block(m) if m.contains("could not be evaluated"))
        );
    }

    #[test]
    fn a_render_error_never_echoes_a_secret_input() {
        let f = flow(&c("{{ inputs.s | number }}", "m", "BLOCK_EXECUTION"));
        let Verdict::Block(m) = evaluate(&f, &json!({"s": "hunter2secret"})) else {
            panic!("a render error blocks");
        };
        assert!(m.contains("could not be evaluated"), "{m}");
        assert!(!m.contains("hunter2secret"), "{m}");
    }

    #[test]
    fn a_secret_input_is_masked_in_the_message_but_readable_in_when() {
        let f = flow(&c(
            "{{ inputs.s == 'x' }}",
            "got {{ inputs.s }}",
            "BLOCK_EXECUTION",
        ));
        assert_eq!(evaluate(&f, &json!({"s": "x"})), Verdict::Pass);
        assert_eq!(
            evaluate(&f, &json!({"s": "y"})),
            Verdict::Block("got ******".into())
        );
    }

    #[test]
    fn no_checks_is_a_pass() {
        let f = crate::spec::parse(
            "id: f\nnamespace: a.b\ntasks:\n  - id: t\n    type: io.kestra.plugin.core.log.Log\n    message: x\n",
        )
        .unwrap();
        assert_eq!(evaluate(&f, &json!({})), Verdict::Pass);
    }
}
