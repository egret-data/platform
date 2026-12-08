//! Write-audit-publish (spec §4): the environment's WAP state and its adoption rule.

use egret_dbt_api::DbtWapState;
use serde_json::Value;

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
