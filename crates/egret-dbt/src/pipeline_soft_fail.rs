//! G3: `soft_fail` on the four sensors, decided where a step result is mapped to a status.
//!
//! Only the step's own timeout is softened, and only when `params.soft_fail` is the JSON boolean
//! `true`. The step and every step that (transitively) lists it in `after` become `skipped`; the
//! run is not failed.

use std::collections::BTreeSet;
use std::time::Duration;

use egret_core::Result;
use egret_dbt_api::{DbtPipelineSpec, DbtStepType};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::run_store::RunRepo;

pub const WAIT_TIMED_OUT: &str = "wait_timed_out";
pub const UPSTREAM_SKIPPED: &str = "upstream_skipped";

/// True only when `soft_fail` is the boolean `true` (`"true"` is not).
pub fn requested(params: &Value) -> bool {
    matches!(params.get("soft_fail"), Some(Value::Bool(true)))
}

/// Whether a timeout came from the step's own `timeout_s` rather than what was left of the run's
/// budget. A tie is the step's own timeout (spec). Durations are whole seconds, so a ceiling on
/// the remaining budget keeps a few milliseconds of setup from turning a tie into the run budget.
pub fn own_timeout_wins(own: Option<Duration>, run_remaining: Duration) -> bool {
    let Some(own) = own else {
        return false;
    };
    let remaining_s = run_remaining.as_secs() + u64::from(run_remaining.subsec_nanos() > 0);
    own <= Duration::from_secs(remaining_s)
}

/// The `outputs` of a softly skipped wait, or `None` when the timeout is not softened.
pub fn soft_outputs(params: &Value, own_wins: bool, polls: u64, waited_s: u64) -> Option<Value> {
    (requested(params) && own_wins)
        .then(|| json!({"soft_failed": true, "polls": polls, "waited_s": waited_s}))
}

/// Whether this attempt is the last one under the step's (or pipeline's) retry policy.
pub async fn is_last_attempt(repo: &RunRepo, run: Uuid, step_id: &str, attempt: i32) -> bool {
    let Ok(Some(spec)) = repo.pipeline_spec(run).await else {
        return true;
    };
    attempt >= max_attempts(&spec, step_id)
}

fn max_attempts(spec: &DbtPipelineSpec, step_id: &str) -> i32 {
    let step = spec.steps.iter().find(|s| s.id == step_id);
    let retry = step.and_then(|s| s.retry.as_ref()).or(spec.retry.as_ref());
    match retry {
        Some(r) if r.attempts > 0 => i32::try_from(r.attempts + 1).unwrap_or(i32::MAX),
        _ => 1,
    }
}

/// Marks every step whose `after` chain contains `from` (transitively) as `skipped`, with
/// `upstream_skipped`. Notify steps are left to be settled when the run ends, as before.
pub async fn skip_dependents(repo: &RunRepo, run: Uuid, from: &str) -> Result<Vec<String>> {
    let Some(spec) = repo.pipeline_spec(run).await? else {
        return Ok(Vec::new());
    };
    let mut skipped: BTreeSet<String> = BTreeSet::new();
    skipped.insert(from.to_string());
    let mut changed = true;
    while changed {
        changed = false;
        for s in &spec.steps {
            if !skipped.contains(&s.id) && s.after.iter().any(|a| skipped.contains(a)) {
                skipped.insert(s.id.clone());
                changed = true;
            }
        }
    }
    let targets: Vec<String> = spec
        .steps
        .iter()
        .filter(|s| s.id != from && skipped.contains(&s.id))
        .filter(|s| s.step_type != DbtStepType::Notify)
        .map(|s| s.id.clone())
        .collect();
    repo.skip_steps(run, &targets, UPSTREAM_SKIPPED).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_fail_is_only_boolean_true() {
        assert!(requested(&json!({"soft_fail": true})));
        for v in [
            json!(false),
            json!("true"),
            json!(1),
            json!(null),
            json!({}),
        ] {
            assert!(!requested(&v), "{v}");
        }
    }

    #[test]
    fn own_timeout_wins_a_tie_and_not_a_shorter_run_budget() {
        assert!(own_timeout_wins(
            Some(Duration::from_secs(60)),
            Duration::from_secs(60)
        ));
        assert!(own_timeout_wins(
            Some(Duration::from_secs(60)),
            Duration::from_millis(59_999)
        ));
        assert!(!own_timeout_wins(
            Some(Duration::from_secs(7200)),
            Duration::from_secs(60)
        ));
        assert!(!own_timeout_wins(None, Duration::from_secs(60)));
    }

    #[test]
    fn soft_outputs_carry_counts_and_only_on_own_timeout_with_true() {
        let params = json!({"soft_fail": true});
        assert_eq!(
            soft_outputs(&params, true, 3, 60),
            Some(json!({"soft_failed": true, "polls": 3, "waited_s": 60}))
        );
        assert_eq!(soft_outputs(&params, false, 3, 60), None);
        assert_eq!(
            soft_outputs(&json!({"soft_fail": "true"}), true, 3, 60),
            None
        );
    }
}
