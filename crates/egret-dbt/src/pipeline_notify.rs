//! `notify` steps of a pipeline run (P4.4): email only.
//!
//! A notify step does not run in its place in the file. Its point is to tell someone how the run
//! ended, and a run stops at the first step that fails, so every notify step of a run is settled
//! once, when the run finishes: `when: failure` (the default) sends if the run ended in `error`
//! or `timed_out`, `when: always` also on `success`. A cancelled run tells nobody.

use crate::run_store::RunRepo;
use egret_dbt_api::{DbtPipelineIssue, DbtPipelineSpec, DbtRunStatus, DbtStepType};
use uuid::Uuid;

/// What a failed notification is called in the log and the audit. Never the address, never the
/// text a mail server answered: both can carry personal data or internals.
pub mod notify_code {
    pub const INVALID_RECIPIENT: &str = "invalid_recipient";
    pub const SMTP_UNAVAILABLE: &str = "smtp_unavailable";
    pub const SEND_FAILED: &str = "send_failed";

    /// The fixed code for whatever a notifier answered: its own code if it gave one, else
    /// `send_failed`.
    pub fn of(why: &str) -> &'static str {
        match why {
            INVALID_RECIPIENT => INVALID_RECIPIENT,
            SMTP_UNAVAILABLE => SMTP_UNAVAILABLE,
            _ => SEND_FAILED,
        }
    }
}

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

/// The distinct people the `notify` steps of a spec tell (trimmed, lower-cased), in file order.
pub fn recipients(spec: &DbtPipelineSpec) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in spec
        .steps
        .iter()
        .filter(|s| s.step_type == DbtStepType::Notify)
    {
        if s.params.get("channel").and_then(|v| v.as_str()) != Some("email") {
            continue;
        }
        if let Some(to) = s.params.get("to").and_then(|v| v.as_str()) {
            let to = to.trim().to_lowercase();
            if !out.contains(&to) {
                out.push(to);
            }
        }
    }
    out
}

/// One finding per `notify` step whose `to` is nobody in the workspace: an address that no
/// member with a grant here owns, or a user id that is not a member. Pure checks live in
/// `pipeline_spec`; this one needs the workspace.
pub async fn member_issues(
    repo: &RunRepo,
    workspace: Uuid,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let mut out = Vec::new();
    for (i, s) in spec.steps.iter().enumerate() {
        if s.step_type != DbtStepType::Notify
            || s.params.get("channel").and_then(|v| v.as_str()) != Some("email")
        {
            continue;
        }
        let Some(to) = s.params.get("to").and_then(|v| v.as_str()) else {
            continue;
        };
        if !valid_recipient(to) {
            continue;
        }
        if !matches!(repo.recipient_email(workspace, to).await, Ok(Some(_))) {
            out.push(crate::pipeline_spec::step_issue(
                i,
                s,
                "params.to",
                egret_dbt_api::issue_codes::RECIPIENT_NOT_MEMBER,
                "the recipient is not a member of this workspace".into(),
            ));
        }
    }
    out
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
