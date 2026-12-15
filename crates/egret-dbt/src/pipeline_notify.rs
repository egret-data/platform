//! `notify` steps of a pipeline run (P4.4): email, Slack or webhook.
//!
//! A notify step does not run in its place in the file. Its point is to tell someone how the run
//! ended, and a run stops at the first step that fails, so every notify step of a run is settled
//! once, when the run finishes: `when: failure` (the default) sends if the run ended in `error`
//! or `timed_out`, `when: always` also on `success`. A cancelled run tells nobody.

use crate::run_store::RunRepo;
use egret_dbt_api::{issue_codes, DbtPipelineIssue, DbtPipelineSpec, DbtRunStatus, DbtStepType};
use uuid::Uuid;

/// What a failed notification is called in the log and the audit. Never the address, never the
/// text a mail server answered: both can carry personal data or internals.
pub mod notify_code {
    pub const INVALID_RECIPIENT: &str = "invalid_recipient";
    pub const SMTP_UNAVAILABLE: &str = "smtp_unavailable";
    pub const SEND_FAILED: &str = "send_failed";
    pub const SLACK_UNAVAILABLE: &str = "slack_unavailable";
    pub const SLACK_REJECTED: &str = "slack_rejected";
    pub const HOST_NOT_ALLOWED: &str = "host_not_allowed";
    pub const WEBHOOK_STATUS: &str = "webhook_status";
    pub const SECRET_NOT_PERMITTED: &str = "secret_not_permitted";
    pub const SECRET_NOT_FOUND: &str = "secret_not_found";

    /// The fixed code for whatever a notifier answered: its own code if it gave one, else
    /// `send_failed`.
    pub fn of(why: &str) -> &'static str {
        match why {
            INVALID_RECIPIENT => INVALID_RECIPIENT,
            SMTP_UNAVAILABLE => SMTP_UNAVAILABLE,
            SLACK_UNAVAILABLE => SLACK_UNAVAILABLE,
            SLACK_REJECTED => SLACK_REJECTED,
            HOST_NOT_ALLOWED => HOST_NOT_ALLOWED,
            WEBHOOK_STATUS => WEBHOOK_STATUS,
            SECRET_NOT_PERMITTED => SECRET_NOT_PERMITTED,
            SECRET_NOT_FOUND => SECRET_NOT_FOUND,
            _ => SEND_FAILED,
        }
    }
}

/// Where one `notify` step sends. It holds what must not be logged (an address, a channel, a
/// URL whose path may be a credential, a signing key), so `Debug` is written by hand and prints
/// none of it.
#[derive(Clone, PartialEq, Eq)]
pub enum StepDestination {
    Email {
        address: String,
    },
    Slack {
        channel: String,
    },
    Webhook {
        url: String,
        signing_key: Option<String>,
    },
}

impl std::fmt::Debug for StepDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Email { .. } => f
                .debug_struct("Email")
                .field("address", &"<redacted>")
                .finish(),
            Self::Slack { .. } => f
                .debug_struct("Slack")
                .field("channel", &"<redacted>")
                .finish(),
            Self::Webhook { signing_key, .. } => f
                .debug_struct("Webhook")
                .field("url", &"<redacted>")
                .field("signing_key", &signing_key.as_ref().map(|_| "<redacted>"))
                .finish(),
        }
    }
}

/// What makes two destinations the same one for "told once per run": an address (any case), a
/// Slack channel (any case, `#` or not) or the exact webhook URL. The signing key is not part of it.
pub fn destination_key(d: &StepDestination) -> String {
    match d {
        StepDestination::Email { address } => format!("email:{}", address.trim().to_lowercase()),
        StepDestination::Slack { channel } => format!(
            "slack:{}",
            channel.trim().trim_start_matches('#').to_lowercase()
        ),
        StepDestination::Webhook { url, .. } => format!("webhook:{url}"),
    }
}

/// The runner's way to open a webhook's signing secret: who may use it, and the vault.
pub type NotifyAccess = (
    std::sync::Arc<dyn crate::step_exec::StepAccess>,
    std::sync::Arc<dyn crate::step_exec::StepSecrets>,
);

/// The value of the workspace secret that signs a webhook step, or the code of why not.
/// `workflow:use_secrets` is asked again here, at send time, and **before** the vault is
/// opened; a runner with no access checker refuses. The value goes to the caller and nowhere else.
pub async fn signing_key(
    access: Option<&NotifyAccess>,
    ctx: &crate::step_exec::StepCtx,
    name: &str,
) -> Result<String, &'static str> {
    let Some((access, secrets)) = access else {
        return Err(notify_code::SECRET_NOT_PERMITTED);
    };
    if !access.may_use_secrets(ctx).await {
        return Err(notify_code::SECRET_NOT_PERMITTED);
    }
    match secrets.value(ctx.workspace, name).await {
        Some(v) if !v.is_empty() => Ok(v),
        _ => Err(notify_code::SECRET_NOT_FOUND),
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

/// A Slack channel name (`#name` or `name`, 1-80 lowercase letters, digits and `._-`) or a
/// channel id (`C...` / `G...`).
pub fn slack_channel_ok(to: &str) -> bool {
    let t = to.trim();
    let bytes = t.as_bytes();
    if (9..=21).contains(&bytes.len())
        && matches!(bytes[0], b'C' | b'G')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return true;
    }
    let name = t.strip_prefix('#').unwrap_or(t).as_bytes();
    !name.is_empty()
        && name.len() <= 80
        && (name[0].is_ascii_lowercase() || name[0].is_ascii_digit())
        && name[1..].iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// A workspace secret name: 1-128 characters, no whitespace and none of `{ } ' "`.
pub fn secret_name_ok(secret: &str) -> bool {
    let n = secret.chars().count();
    (1..=128).contains(&n)
        && !secret
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '{' | '}' | '\'' | '"'))
}

const WEBHOOK_NO_TEMPLATE: &str =
    "write where the message goes as it is: no variable or secret here";

pub(crate) fn webhook_url_base_problem(raw: &str) -> Option<(&'static str, &'static str)> {
    let Some(parsed) = raw
        .starts_with("https://")
        .then(|| url::Url::parse(raw).ok())
        .flatten()
    else {
        return Some((
            issue_codes::PARAM_INVALID,
            "the url of a webhook must be https",
        ));
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Some((
            issue_codes::PARAM_INVALID,
            "the url cannot hold a user name or password",
        ));
    }
    if raw.chars().count() > 2048 {
        return Some((
            issue_codes::LIMIT_EXCEEDED,
            "the url is at most 2048 characters",
        ));
    }
    None
}

/// Why a webhook url is refused, with the issue code and message; `None` when it is accepted.
pub fn webhook_url_problem(raw: &str) -> Option<(&'static str, &'static str)> {
    if let Some(problem) = webhook_url_base_problem(raw) {
        return Some(problem);
    }
    if raw.contains("{{") {
        return Some((issue_codes::PARAM_INVALID, WEBHOOK_NO_TEMPLATE));
    }
    None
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

/// One warning per slack notify step when the workspace has no Slack app configured. A query
/// error says nothing (the author cannot fix it here) rather than an error.
pub async fn slack_warnings(
    db: &egret_metastore::Db,
    workspace: Uuid,
    spec: &DbtPipelineSpec,
) -> Vec<DbtPipelineIssue> {
    let slack_steps: Vec<_> = spec
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.step_type == DbtStepType::Notify
                && s.params.get("channel").and_then(|v| v.as_str()) == Some("slack")
        })
        .collect();
    if slack_steps.is_empty() {
        return Vec::new();
    }
    let exists: Result<bool, sqlx::Error> = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM automation.slack_config WHERE workspace_id = $1)",
    )
    .bind(workspace)
    .fetch_one(&db.pool)
    .await;
    match exists {
        Ok(true) => Vec::new(),
        Ok(false) => slack_steps
            .into_iter()
            .map(|(i, s)| {
                crate::pipeline_spec::step_issue(
                    i,
                    s,
                    "params.to",
                    issue_codes::SLACK_NOT_CONFIGURED,
                    "this workspace has no Slack app yet; the step will fail until an administrator sets one up".into(),
                )
            })
            .collect(),
        Err(e) => {
            tracing::debug!(error = %e, "slack config lookup failed");
            Vec::new()
        }
    }
}

/// Whether a step with this `when` sends for a run that ended like this.
pub fn should_send(when: &str, status: DbtRunStatus) -> bool {
    match status {
        DbtRunStatus::Success => when == "always" || when == "success",
        DbtRunStatus::Error | DbtRunStatus::TimedOut => when == "failure" || when == "always",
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
        assert!(should_send("success", DbtRunStatus::Success));
        assert!(!should_send("success", DbtRunStatus::Error));
        assert!(!should_send("success", DbtRunStatus::TimedOut));
        assert!(!should_send("success", DbtRunStatus::Cancelled));
    }

    #[test]
    fn slack_channel_grammar() {
        for good in [
            "#data-alerts",
            "data-alerts",
            "C0123ABCD9",
            " #ops ",
            "G12345678",
        ] {
            assert!(slack_channel_ok(good), "{good:?}");
        }
        let long = format!("#{}", "a".repeat(81));
        for bad in [
            "",
            " ",
            "#",
            "#Data",
            "#a b",
            &long,
            "@user",
            "#C0123ABCD9",
            "C0123",
            "C0123abcd9",
            "c0123ABCD9",
        ] {
            assert!(!slack_channel_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn secret_name_grammar() {
        for good in ["PAGER_KEY", "a", &"a".repeat(128)] {
            assert!(secret_name_ok(good), "{good:?}");
        }
        for bad in ["", "a b", "{{x}}", &"a".repeat(129), "it's", "a\"b"] {
            assert!(!secret_name_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn webhook_url_problem_cases() {
        assert_eq!(webhook_url_problem("https://hooks.example.com/x?y=1"), None);
        let prefix = "https://h.test/";
        let long_ok = format!("{prefix}{}", "a".repeat(2048 - prefix.len()));
        assert_eq!(long_ok.chars().count(), 2048);
        assert_eq!(webhook_url_problem(&long_ok), None);
        let too_long = format!("{prefix}{}", "a".repeat(2049 - prefix.len()));
        assert_eq!(
            webhook_url_problem(&too_long),
            Some((
                issue_codes::LIMIT_EXCEEDED,
                "the url is at most 2048 characters"
            ))
        );
        for bad in ["http://hooks.example.com", "ftp://x", "https://"] {
            assert_eq!(
                webhook_url_problem(bad),
                Some((
                    issue_codes::PARAM_INVALID,
                    "the url of a webhook must be https"
                )),
                "{bad}"
            );
        }
        assert_eq!(
            webhook_url_problem("https://u:p@h.test/"),
            Some((
                issue_codes::PARAM_INVALID,
                "the url cannot hold a user name or password"
            ))
        );
        for bad in [
            "https://h.test/{{ ds }}",
            "https://h.test/{{ secret('K') }}",
        ] {
            assert_eq!(
                webhook_url_problem(bad),
                Some((
                    issue_codes::PARAM_INVALID,
                    "write where the message goes as it is: no variable or secret here"
                )),
                "{bad}"
            );
        }
    }

    #[test]
    fn debug_of_a_destination_prints_no_url_channel_address_or_key() {
        let hook = StepDestination::Webhook {
            url: "https://h.test/T0K3N".into(),
            signing_key: Some("s3cr3t".into()),
        };
        let shown = format!("{hook:?}");
        assert!(
            !shown.contains("s3cr3t") && !shown.contains("T0K3N") && !shown.contains("h.test"),
            "{shown}"
        );
        assert!(
            shown.contains("Webhook") && shown.contains("<redacted>"),
            "{shown}"
        );
        let plain = format!(
            "{:?}",
            StepDestination::Webhook {
                url: "https://h.test/T0K3N".into(),
                signing_key: None
            }
        );
        assert!(
            plain.contains("None") && !plain.contains("T0K3N"),
            "{plain}"
        );
        let slack = format!(
            "{:?}",
            StepDestination::Slack {
                channel: "#secret-room".into()
            }
        );
        assert!(
            slack.contains("Slack") && !slack.contains("secret-room"),
            "{slack}"
        );
        let mail = format!(
            "{:?}",
            StepDestination::Email {
                address: "ops@acme.test".into()
            }
        );
        assert!(
            mail.contains("Email") && !mail.contains("ops@acme.test"),
            "{mail}"
        );
        // The pretty form is the same.
        assert!(!format!("{hook:#?}").contains("T0K3N"));
    }

    #[test]
    fn destinations_dedupe_by_their_key() {
        let slack = |c: &str| destination_key(&StepDestination::Slack { channel: c.into() });
        assert_eq!(slack("#Ops"), slack("ops"));
        assert_eq!(slack("#Ops"), "slack:ops");
        assert_ne!(slack("#ops"), slack("#ops2"));
        let hook = |u: &str, k: Option<&str>| {
            destination_key(&StepDestination::Webhook {
                url: u.into(),
                signing_key: k.map(Into::into),
            })
        };
        assert_eq!(hook("https://h.test/a", None), "webhook:https://h.test/a");
        assert_ne!(
            hook("https://h.test/a", None),
            hook("https://h.test/b", None)
        );
        // A URL is compared as written: the path is case-sensitive.
        assert_ne!(
            hook("https://h.test/A", None),
            hook("https://h.test/a", None)
        );
        // The signing key is not part of it, and never shows.
        assert_eq!(
            hook("https://h.test/a", Some("k")),
            hook("https://h.test/a", None)
        );
        assert_eq!(
            destination_key(&StepDestination::Email {
                address: "Ops@Acme.Test".into()
            }),
            "email:ops@acme.test"
        );
        // The three kinds never collide.
        assert_ne!(
            slack("x"),
            destination_key(&StepDestination::Email {
                address: "x".into()
            })
        );
    }

    #[test]
    fn a_code_passes_through_and_anything_else_is_send_failed() {
        for code in [
            "invalid_recipient",
            "smtp_unavailable",
            "slack_unavailable",
            "slack_rejected",
            "host_not_allowed",
            "webhook_status",
            "secret_not_permitted",
            "secret_not_found",
            "send_failed",
        ] {
            assert_eq!(notify_code::of(code), code);
        }
        for other in [
            "Slack said channel_not_found",
            "https://h.test/T0K3N",
            "",
            "webhook_status: 500",
            "timed out",
        ] {
            assert_eq!(notify_code::of(other), "send_failed", "{other}");
        }
    }

    mod signing {
        use super::super::*;
        use crate::step_exec::{StepAccess, StepCtx, StepSecrets};
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::Arc;

        struct Access(bool);
        #[async_trait::async_trait]
        impl StepAccess for Access {
            async fn may_use_secrets(&self, _ctx: &StepCtx) -> bool {
                self.0
            }
        }
        #[derive(Default)]
        struct Secrets {
            value: Option<String>,
            calls: AtomicU32,
        }
        #[async_trait::async_trait]
        impl StepSecrets for Secrets {
            async fn value(&self, _workspace: Uuid, _name: &str) -> Option<String> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.value.clone()
            }
        }
        fn ctx() -> StepCtx {
            StepCtx {
                workspace: Uuid::nil(),
                environment: Uuid::nil(),
                run: Uuid::nil(),
                step_id: "n".into(),
                attempt: 1,
                principal: "svc:x".into(),
                release: None,
                params: serde_json::json!({}),
                timeout: std::time::Duration::from_secs(1),
            }
        }
        fn wiring(allow: bool, value: Option<&str>) -> (NotifyAccess, Arc<Secrets>) {
            let secrets = Arc::new(Secrets {
                value: value.map(Into::into),
                ..Default::default()
            });
            ((Arc::new(Access(allow)), secrets.clone()), secrets)
        }

        #[tokio::test]
        async fn the_key_is_read_only_after_access_says_yes() {
            let (w, secrets) = wiring(true, Some("s3cr3t"));
            assert_eq!(
                signing_key(Some(&w), &ctx(), "K").await,
                Ok("s3cr3t".to_string())
            );
            assert_eq!(secrets.calls.load(Ordering::SeqCst), 1);
        }

        #[tokio::test]
        async fn a_refusal_never_reads_the_secret() {
            let (w, secrets) = wiring(false, Some("s3cr3t"));
            assert_eq!(
                signing_key(Some(&w), &ctx(), "K").await,
                Err("secret_not_permitted")
            );
            assert_eq!(
                secrets.calls.load(Ordering::SeqCst),
                0,
                "the vault was opened for a refused step"
            );
        }

        #[tokio::test]
        async fn no_wiring_is_a_refusal_not_a_pass() {
            assert_eq!(
                signing_key(None, &ctx(), "K").await,
                Err("secret_not_permitted")
            );
        }

        #[tokio::test]
        async fn a_missing_secret_is_secret_not_found() {
            let (w, secrets) = wiring(true, None);
            assert_eq!(
                signing_key(Some(&w), &ctx(), "K").await,
                Err("secret_not_found")
            );
            assert_eq!(secrets.calls.load(Ordering::SeqCst), 1);
        }

        #[tokio::test]
        async fn an_empty_secret_is_not_a_key() {
            let (w, _) = wiring(true, Some(""));
            assert_eq!(
                signing_key(Some(&w), &ctx(), "K").await,
                Err("secret_not_found")
            );
        }
    }
}
