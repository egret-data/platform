//! Mail on the access-request workflow (KI-210).
//!
//! `egret-workspace` cannot reach the SMTP delivery code (`egret-automation`
//! depends on this crate), so the handlers talk to a small port. `egret-bin`
//! implements it with the workspace's SMTP configuration. Delivery is best
//! effort: it runs after the decision is stored, never changes the response, and
//! a missing SMTP configuration simply means no mail.

use uuid::Uuid;

/// One mail to send for a workspace. `to` holds addresses only; the body carries
/// names and the request reason/note, never tokens or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequestMail {
    /// Whose SMTP configuration sends it (the workspace the request targets).
    pub workspace_id: Uuid,
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
}

#[async_trait::async_trait]
pub trait AccessRequestNotifier: Send + Sync {
    /// Deliver `mail`. Implementations log failures; they cannot fail the caller.
    async fn notify(&self, mail: AccessRequestMail);
}

/// A requester who filed another request for the same workspace within this
/// window does not trigger another "created" mail to the admins (the request
/// itself is still stored). A constant, not configuration.
pub const CREATED_MAIL_COOLDOWN: chrono::Duration = chrono::Duration::minutes(60);

/// Strip control characters so a user-chosen name can never add a header line.
fn one_line(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

/// To the workspace admins: someone asked to join.
pub fn created_mail(
    workspace_id: Uuid,
    admins: Vec<String>,
    workspace_name: &str,
    requester_name: &str,
    requester_email: &str,
    role: &str,
    reason: &str,
) -> AccessRequestMail {
    let ws = one_line(workspace_name);
    let who = one_line(requester_name);
    // Defence in depth: the route already refuses a longer reason.
    let reason: String = reason
        .trim()
        .chars()
        .take(crate::access_requests::MAX_REASON_CHARS)
        .collect();
    let reason = reason.as_str();
    let mut body = format!(
        "{who} ({}) asked to join the workspace \"{ws}\" as {role}.\n",
        one_line(requester_email)
    );
    if !reason.is_empty() {
        body.push_str(&format!("\nReason given:\n{reason}\n"));
    }
    body.push_str(
        "\nReview it under Workspace settings > Members > Access requests, \
         where you can approve or deny it.\n",
    );
    AccessRequestMail {
        workspace_id,
        to: admins,
        subject: format!("[Egret] Access request for {ws} from {who}"),
        body,
    }
}

/// To the requester: the decision.
pub fn decided_mail(
    workspace_id: Uuid,
    requester_email: &str,
    workspace_name: &str,
    approved: bool,
    role: Option<&str>,
    note: Option<&str>,
) -> AccessRequestMail {
    let ws = one_line(workspace_name);
    let mut body = if approved {
        format!(
            "Your request to join the workspace \"{ws}\" was approved{}.\n",
            role.map(|r| format!(" with the role {r}"))
                .unwrap_or_default()
        )
    } else {
        format!("Your request to join the workspace \"{ws}\" was denied.\n")
    };
    if let Some(n) = note.map(str::trim).filter(|n| !n.is_empty()) {
        body.push_str(&format!("\nNote from the admin:\n{n}\n"));
    }
    AccessRequestMail {
        workspace_id,
        to: vec![requester_email.to_string()],
        subject: format!(
            "[Egret] Your request to join {ws} was {}",
            if approved { "approved" } else { "denied" }
        ),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_never_carries_a_line_break() {
        let m = created_mail(
            Uuid::nil(),
            vec!["a@x.io".into()],
            "WS\r\nBcc: evil@x.io",
            "Eve\nX-Foo: 1",
            "e@x.io",
            "ws_viewer",
            "",
        );
        assert!(!m.subject.contains('\n') && !m.subject.contains('\r'));
    }

    #[test]
    fn the_mail_truncates_a_long_reason() {
        let long = "x".repeat(5000);
        let m = created_mail(
            Uuid::nil(),
            vec!["a@x.io".into()],
            "W",
            "N",
            "e@x.io",
            "r",
            &long,
        );
        assert!(m.body.contains(&"x".repeat(1000)));
        assert!(!m.body.contains(&"x".repeat(1001)));
    }

    #[test]
    fn decision_mail_goes_only_to_the_requester() {
        let m = decided_mail(Uuid::nil(), "r@x.io", "Sales", false, None, Some(" no "));
        assert_eq!(m.to, vec!["r@x.io".to_string()]);
        assert!(m.body.contains("denied") && m.body.contains("no"));
        assert!(m.subject.contains("denied"));
    }
}
