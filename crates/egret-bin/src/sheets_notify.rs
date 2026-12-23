//! Email to a workbook's owner when their scheduled refresh (or their own Run now) failed
//! (S4 spec §4.5). It uses the workspace's SMTP settings, the ones alerts and dbt use. Every
//! `Err` is a **kind** (`no_smtp`, `no_recipient`, `send_failed`), never an address or an SMTP
//! message, because `egret-sheets` audits it as `sheet.refresh_notify_failed`.

use std::sync::Arc;

use egret_automation::deliver::smtp_config::SmtpConfigRepo;
use egret_metastore::Db;
use egret_sheets::dto::RefreshStatus;
use egret_sheets::refresh::schedule::SheetNotifier;
use uuid::Uuid;

use crate::dbt_notify::{email_message, StepTransport};

pub struct SheetsNotifier {
    pub db: Db,
    pub smtp: SmtpConfigRepo,
    pub transport: Arc<dyn StepTransport>,
}

/// The subject and plain-text body. Tab keys and reasons are the owner's own workbook's.
pub fn message(name: &str, status: &RefreshStatus) -> (String, String) {
    let subject = format!("Refresh of \"{name}\" failed");
    let mut body = format!(
        "The scheduled refresh of the workbook \"{name}\" failed at {}.\n\n\
         The workbook keeps showing its last good data.\n",
        status.at.format("%Y-%m-%d %H:%M UTC")
    );
    for t in &status.tabs {
        body.push_str(&format!("\n- {} ({}): {}", t.key, t.code, t.message));
    }
    body.push_str(
        "\n\nOpen the workbook in Egret Sheets and use Run now once the cause is fixed.\n",
    );
    (subject, body)
}

#[async_trait::async_trait]
impl SheetNotifier for SheetsNotifier {
    async fn refresh_failed(
        &self,
        workspace: Uuid,
        owner: Uuid,
        _workbook: Uuid,
        name: &str,
        status: &RefreshStatus,
    ) -> Result<(), String> {
        let config = self
            .smtp
            .get(workspace)
            .await
            .map_err(|_| "no_smtp".to_string())?
            .ok_or_else(|| "no_smtp".to_string())?;
        let password = self
            .smtp
            .resolve_password(&config)
            .await
            .map_err(|_| "no_smtp".to_string())?;
        let to: Option<String> =
            sqlx::query_scalar("SELECT email::text FROM users WHERE id = $1 AND status = 'active'")
                .bind(owner)
                .fetch_optional(&self.db.pool)
                .await
                .map_err(|_| "no_recipient".to_string())?;
        let to = vec![to.ok_or_else(|| "no_recipient".to_string())?];
        let (subject, body) = message(name, status);
        self.transport
            .send_email(&config, password, &email_message(&to, &subject, body))
            .await
            .map_err(|_| "send_failed".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_sheets::dto::{RefreshState, RefreshTabStatus, RefreshVia};

    #[test]
    fn the_mail_names_the_workbook_and_each_failed_tab() {
        let status = RefreshStatus {
            state: RefreshState::Failed,
            at: "2026-12-23T01:00:00Z".parse().unwrap(),
            via: RefreshVia::Schedule,
            tabs: vec![RefreshTabStatus {
                key: "orders".into(),
                code: "source_forbidden".into(),
                message: "You can no longer read this table.".into(),
            }],
        };
        let (subject, body) = message("Sales", &status);
        assert_eq!(subject, "Refresh of \"Sales\" failed");
        assert!(body.contains("orders (source_forbidden): You can no longer read this table."));
        assert!(body.contains("2026-12-23 01:00 UTC"));
    }
}
