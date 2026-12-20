//! Sends the access-request mails (KI-210) through the target workspace's SMTP
//! settings: the same relay alerts and reports use, configured under
//! Settings > Notifications. `egret-workspace` owns the workflow and hands each
//! mail to this notifier; nothing here can fail the request that triggered it.

use egret_workspace::notify::{AccessRequestMail, AccessRequestNotifier};

use super::email::{send, EmailMessage};
use super::smtp_config::SmtpConfigRepo;

/// What happened to one mail. Returned by [`SmtpAccessRequestNotifier::deliver`]
/// so tests can tell "no SMTP configured" from "sent" from "relay refused".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailOutcome {
    /// The workspace has no SMTP settings: nothing is sent (not an error).
    NotConfigured,
    Sent,
    /// Lookup or relay failed; logged, never surfaced to the requester or admin.
    Failed(String),
}

#[derive(Clone)]
pub struct SmtpAccessRequestNotifier {
    smtp: SmtpConfigRepo,
}

impl SmtpAccessRequestNotifier {
    pub fn new(smtp: SmtpConfigRepo) -> Self {
        Self { smtp }
    }

    pub async fn deliver(&self, mail: &AccessRequestMail) -> MailOutcome {
        let config = match self.smtp.get(mail.workspace_id).await {
            Ok(Some(c)) => c,
            Ok(None) => return MailOutcome::NotConfigured,
            Err(e) => return MailOutcome::Failed(e.to_string()),
        };
        let password = match self.smtp.resolve_password(&config).await {
            Ok(p) => p,
            Err(e) => return MailOutcome::Failed(e.to_string()),
        };
        let msg = EmailMessage {
            to: &mail.to,
            subject: &mail.subject,
            body: mail.body.clone(),
            html: None,
            attachments: Vec::new(),
        };
        match send(&config, password, &msg).await {
            Ok(()) => MailOutcome::Sent,
            Err(e) => MailOutcome::Failed(e.to_string()),
        }
    }
}

#[async_trait::async_trait]
impl AccessRequestNotifier for SmtpAccessRequestNotifier {
    async fn notify(&self, mail: AccessRequestMail) {
        // The recipient list is personal data: log the count, not the addresses.
        match self.deliver(&mail).await {
            MailOutcome::Sent => {
                tracing::debug!(workspace = %mail.workspace_id, recipients = mail.to.len(), "access-request mail sent");
            }
            MailOutcome::NotConfigured => {
                tracing::debug!(workspace = %mail.workspace_id, "access-request mail skipped: no SMTP settings");
            }
            MailOutcome::Failed(e) => {
                tracing::warn!(workspace = %mail.workspace_id, recipients = mail.to.len(), error = %e, "access-request mail failed");
            }
        }
    }
}
