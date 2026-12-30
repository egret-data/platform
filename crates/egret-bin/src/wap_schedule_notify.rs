//! Email to the owner of a scheduled rerun when its build or audit failed. Uses the workspace's
//! SMTP settings (the ones alerts and dbt use). Errors are kinds only, never an address.

use std::sync::Arc;

use egret_automation::deliver::smtp_config::SmtpConfigRepo;
use egret_dbt::WapScheduleNotifier;
use egret_metastore::Db;
use uuid::Uuid;

use crate::dbt_notify::{email_message, StepTransport};

pub struct RedeployScheduleNotifier {
    pub db: Db,
    pub smtp: SmtpConfigRepo,
    pub transport: Arc<dyn StepTransport>,
}

pub fn message(name: &str, reason: &str) -> (String, String) {
    let subject = format!("Scheduled rerun of \"{name}\" failed");
    let body = format!(
        "The scheduled rerun of environment \"{name}\" failed.\n\n{reason}\n\n\
         The schedule stays on; the next run comes at its time.\n"
    );
    (subject, body)
}

#[async_trait::async_trait]
impl WapScheduleNotifier for RedeployScheduleNotifier {
    async fn rerun_failed(
        &self,
        workspace: Uuid,
        owner: Uuid,
        _environment: Uuid,
        name: &str,
        reason: &str,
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
        let (subject, body) = message(name, reason);
        self.transport
            .send_email(&config, password, &email_message(&to, &subject, body))
            .await
            .map_err(|_| "send_failed".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mail_names_the_environment_and_reason() {
        let (subject, body) = message("prod", "The audit failed; readers kept the previous data.");
        assert_eq!(subject, "Scheduled rerun of \"prod\" failed");
        assert!(body.contains("The audit failed; readers kept the previous data."));
        assert!(body.contains("The schedule stays on"));
    }
}
