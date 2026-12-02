//! A polling `kestra.<FQCN>` plugin trigger (#18d-2b): scheduled every
//! `interval`, like [`super::http_trigger`]. The poll is
//! `scheduler::fire::run_plugin_poll`.
//!
//! Kestra's `PollingTriggerInterface.getInterval()` is a `Duration` field with
//! a 60-second default; neither the catalog (trigger classes are `excluded`,
//! it holds no trigger property schemas) nor the host exposes it, so the
//! scheduler reads the trigger's own `interval` key.

use chrono::TimeDelta;

use super::duration::parse_duration;
use super::http_trigger::DEFAULT_INTERVAL;

/// The poll cadence from the trigger's `interval` property (ISO-8601), 60s
/// when absent. A zero or negative interval is refused.
pub fn interval(spec: &serde_json::Value) -> Result<TimeDelta, String> {
    let raw = match spec.get("interval") {
        None | Some(serde_json::Value::Null) => return Ok(DEFAULT_INTERVAL),
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(other) => return Err(format!("interval: `{other}` is not an ISO-8601 duration")),
    };
    let d = parse_duration(raw).map_err(|e| format!("interval: {e}"))?;
    if d <= TimeDelta::zero() {
        return Err(format!("interval: `{raw}` must be longer than zero"));
    }
    Ok(d)
}

/// What the scheduler will not honour on this trigger; empty when acceptable.
pub fn refusals(spec: &serde_json::Value) -> Vec<String> {
    interval(spec).err().into_iter().collect()
}

/// An edit to the type or any property re-initialises the row.
pub fn spec_key(r#type: &str, spec: &serde_json::Value) -> String {
    format!("plugin|{}|{}", r#type, spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interval_defaults_to_sixty_seconds_and_overrides() {
        assert_eq!(interval(&json!({})).unwrap(), TimeDelta::seconds(60));
        assert_eq!(
            interval(&json!({"interval": "PT30S"})).unwrap(),
            TimeDelta::seconds(30)
        );
        assert!(interval(&json!({"interval": "PT0S"})).is_err());
        assert!(interval(&json!({"interval": "nonsense"})).is_err());
        assert!(interval(&json!({"interval": 5})).is_err());
    }

    #[test]
    fn the_spec_key_follows_type_and_properties() {
        let a = spec_key("kestra.x.Trigger", &json!({"sql": "select 1"}));
        assert_ne!(a, spec_key("kestra.x.Trigger", &json!({"sql": "select 2"})));
        assert_ne!(a, spec_key("kestra.y.Trigger", &json!({"sql": "select 1"})));
        assert_eq!(a, spec_key("kestra.x.Trigger", &json!({"sql": "select 1"})));
    }
}
