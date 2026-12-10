//! `notify` steps of a pipeline run (P4.4): email only.
//!
//! A notify step does not run in its place in the file. Its point is to tell someone how the run
//! ended, and a run stops at the first step that fails, so every notify step of a run is settled
//! once, when the run finishes: `when: failure` (the default) sends if the run ended in `error`
//! or `timed_out`, `when: always` also on `success`. A cancelled run tells nobody.

use egret_dbt_api::DbtRunStatus;
use uuid::Uuid;

/// A recipient is an email address, or the id of a user who is a member of the workspace.
pub fn valid_recipient(to: &str) -> bool {
    let to = to.trim();
    if Uuid::parse_str(to).is_ok() {
        return true;
    }
    to.len() <= 254
        && to.matches('@').count() == 1
        && !to.contains(char::is_whitespace)
        && to.split_once('@').is_some_and(|(l, d)| {
            !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')
        })
}

/// Whether a step with this `when` sends for a run that ended like this.
pub fn should_send(when: &str, status: DbtRunStatus) -> bool {
    match status {
        DbtRunStatus::Success => when == "always",
        DbtRunStatus::Error | DbtRunStatus::TimedOut => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients() {
        assert!(valid_recipient("ops@example.test"));
        assert!(valid_recipient("2f9b2a58-6a5e-4a62-9b6f-6a1d5a4a7c11"));
        for bad in ["", "ops", "a@b", "a b@c.d", "@c.d", "a@@c.d", "a@.d."] {
            assert!(!valid_recipient(bad), "{bad}");
        }
    }

    #[test]
    fn when_decides() {
        assert!(should_send("failure", DbtRunStatus::Error));
        assert!(should_send("failure", DbtRunStatus::TimedOut));
        assert!(!should_send("failure", DbtRunStatus::Success));
        assert!(should_send("always", DbtRunStatus::Success));
        assert!(!should_send("always", DbtRunStatus::Cancelled));
    }
}
