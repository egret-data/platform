//! Write-audit-publish (spec §4): the environment's WAP state and its adoption rule.

use egret_dbt_api::DbtWapState;
use serde_json::Value;
use sqlx::PgPool;

/// The one plain sentence of `wap_build_refused`: names the redeploy action and its schedule.
pub(crate) const BUILD_REFUSED_SENTENCE: &str = "This environment audits dbt data before publishing it, so a run that builds models is stopped here; use Run the current release again or its schedule to refresh its data.";

/// `{enabled, adopted}` of an environment's `wap` column; a value that does not parse reads as
/// off, the column default.
pub(crate) fn wap_state(v: &Value) -> DbtWapState {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    DbtWapState {
        enabled: flag("enabled"),
        adopted: flag("adopted"),
    }
}

/// The first deployment of a WAP environment whose tables are not adopted yet renames them, so it
/// needs the caller's explicit `confirm_adopt: true`.
pub(crate) fn needs_adoption_confirmation(s: DbtWapState, confirm: Option<bool>) -> bool {
    s.enabled && !s.adopted && confirm != Some(true)
}

/// Whether a dbt command (its first word) builds models, seeds, snapshots or runs a macro:
/// the commands that write to the published schema and are refused while
/// write-audit-publish is on.
pub(crate) fn command_builds_models(command: &str) -> bool {
    matches!(
        command.split_whitespace().next(),
        Some("build" | "run" | "seed" | "snapshot" | "run-operation")
    )
}

pub(crate) fn steps_build_models(steps: &[String]) -> bool {
    steps.iter().any(|s| command_builds_models(s))
}

/// Whether a pipeline step builds models: its type or its command.
pub(crate) fn pipeline_step_builds_models(step_type: Option<&str>, command: &str) -> bool {
    matches!(
        step_type,
        Some("dbt.build" | "dbt.run" | "dbt.seed" | "dbt.snapshot" | "dbt.run_operation")
    ) || command_builds_models(command)
}

/// The answer of the check made again just before a model-building step starts: when the
/// environment cannot be read, the step is refused.
pub(crate) fn refused_on_recheck<E>(wap_enabled: Result<bool, E>) -> bool {
    wap_enabled.unwrap_or(true)
}

/// Whether the environment has write-audit-publish turned on.
pub(crate) async fn environment_wap_enabled(
    pool: &PgPool,
    env: uuid::Uuid,
) -> Result<bool, sqlx::Error> {
    let value: Option<bool> = sqlx::query_scalar(
        "SELECT COALESCE((wap->>'enabled')::boolean, false) FROM dbt.environments WHERE id = $1",
    )
    .bind(env)
    .fetch_optional(pool)
    .await?;
    Ok(value.unwrap_or(false))
}

/// Whether `run` is a queued run that builds models in an environment with write-audit-publish on.
pub(crate) async fn run_builds_models_in_wap<'e, E>(
    exec: E,
    run: uuid::Uuid,
) -> Result<bool, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query_scalar(
        "SELECT COALESCE((e.wap->>'enabled')::boolean, false) \
                AND EXISTS (SELECT 1 FROM dbt.job_run_steps s WHERE s.run_id = r.id \
                           AND (s.step_type IN ('dbt.build','dbt.run','dbt.seed','dbt.snapshot','dbt.run_operation') \
                                OR lower(split_part(btrim(s.command), ' ', 1)) \
                                   IN ('build','run','seed','snapshot','run-operation'))) \
           FROM dbt.job_runs r JOIN dbt.environments e ON e.id = r.environment_id \
          WHERE r.id = $1",
    )
    .bind(run)
    .fetch_optional(exec)
    .await
    .map(|v| v.unwrap_or(false))
}

/// The error text stored on a run refused at claim: its code and the sentence.
pub(crate) fn build_refused_error() -> String {
    format!("wap_build_refused: {BUILD_REFUSED_SENTENCE}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn state_reads_the_column_and_defaults_to_off() {
        assert_eq!(
            wap_state(&json!({"enabled": true, "adopted": false, "gc_enabled": true})),
            DbtWapState {
                enabled: true,
                adopted: false
            }
        );
        assert_eq!(
            wap_state(&json!({})),
            DbtWapState {
                enabled: false,
                adopted: false
            }
        );
        assert_eq!(
            wap_state(&json!("x")),
            DbtWapState {
                enabled: false,
                adopted: false
            }
        );
    }

    #[test]
    fn a_recheck_that_cannot_read_the_environment_refuses() {
        assert!(refused_on_recheck::<()>(Err(())));
        assert!(refused_on_recheck::<()>(Ok(true)));
        assert!(!refused_on_recheck::<()>(Ok(false)));
    }

    #[test]
    fn only_model_building_commands_are_refused() {
        for c in [
            "build",
            "run --select x",
            "seed",
            "snapshot --select s",
            "run-operation grant_things",
        ] {
            assert!(command_builds_models(c), "{c}");
        }
        for c in ["test", "docs generate", "source freshness", "compile", ""] {
            assert!(!command_builds_models(c), "{c}");
        }
        assert!(pipeline_step_builds_models(Some("dbt.build"), "build"));
        assert!(pipeline_step_builds_models(Some("dbt.seed"), "seed"));
        assert!(pipeline_step_builds_models(None, "run"));
        assert!(pipeline_step_builds_models(
            Some("dbt.run_operation"),
            "run-operation x"
        ));
        // Refused by its type alone: a macro can write anywhere.
        assert!(pipeline_step_builds_models(Some("dbt.run_operation"), ""));
        assert!(!pipeline_step_builds_models(Some("dbt.test"), "test"));
        assert!(!pipeline_step_builds_models(
            Some("dbt.source_freshness"),
            "source freshness"
        ));
    }

    #[test]
    fn confirmation_is_needed_only_for_an_enabled_unadopted_environment() {
        let s = |e, a| DbtWapState {
            enabled: e,
            adopted: a,
        };
        assert!(needs_adoption_confirmation(s(true, false), None));
        assert!(needs_adoption_confirmation(s(true, false), Some(false)));
        assert!(!needs_adoption_confirmation(s(true, false), Some(true)));
        assert!(!needs_adoption_confirmation(s(true, true), None));
        assert!(!needs_adoption_confirmation(s(false, false), None));
    }
}
