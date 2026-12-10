//! Delivery of a dbt job's notifications: email through the workspace's SMTP settings (the
//! ones alerts use), a webhook through the egress guard (https only, vetted and pinned).

use egret_automation::deliver::email::{self, EmailMessage};
use egret_automation::deliver::smtp_config::SmtpConfigRepo;
use egret_dbt::pipeline_notify::notify_code;
use egret_dbt::{RunNotice, RunNotifier};
use egret_dbt_api::{DbtNotifyKind, DbtNotifyTarget};
use egret_egress::{EgressOptions, RequestSpec, Resolver, SsrfPolicy};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub struct DbtNotifier {
    pub smtp: SmtpConfigRepo,
    pub policy: SsrfPolicy,
    pub resolver: Arc<dyn Resolver>,
}

fn subject(n: &RunNotice) -> String {
    let what = match n.status.as_str() {
        "success" => "succeeded",
        "timed_out" => "timed out",
        _ => "failed",
    };
    let kind = if n.pipeline { "pipeline" } else { "job" };
    format!("dbt {kind} {} {what}", n.job_name)
}

fn text(n: &RunNotice) -> String {
    let kind = if n.pipeline { "pipeline" } else { "job" };
    let mut t = format!(
        "dbt {kind}: {}\nstatus: {}\nrun: {}\n",
        n.job_name, n.status, n.run_id
    );
    if let Some(m) = &n.message {
        t.push_str(&format!("{m}\n"));
    }
    if let Some(e) = &n.error {
        t.push_str(&format!("error: {e}\n"));
    }
    t
}

#[async_trait::async_trait]
impl RunNotifier for DbtNotifier {
    async fn send(
        &self,
        workspace: Uuid,
        target: &DbtNotifyTarget,
        notice: &RunNotice,
    ) -> Result<(), String> {
        match target.kind {
            DbtNotifyKind::Email => {
                let unavailable = |_| notify_code::SMTP_UNAVAILABLE.to_string();
                let config = self
                    .smtp
                    .get(workspace)
                    .await
                    .map_err(unavailable)?
                    .ok_or_else(|| notify_code::SMTP_UNAVAILABLE.to_string())?;
                let password = self
                    .smtp
                    .resolve_password(&config)
                    .await
                    .map_err(unavailable)?;
                let to = [target.target.clone()];
                email::send(
                    &config,
                    password,
                    &EmailMessage {
                        to: &to,
                        subject: &subject(notice),
                        body: text(notice),
                        html: None,
                        attachments: Vec::new(),
                    },
                )
                .await
                .map_err(|_| notify_code::SEND_FAILED.to_string())
            }
            DbtNotifyKind::Webhook => {
                if !target.target.starts_with("https://") {
                    return Err("a webhook must be an https URL".into());
                }
                let body = serde_json::to_vec(&serde_json::json!({
                    "event": "dbt.run.finished",
                    "run_id": notice.run_id,
                    "job_id": notice.job_id,
                    "job": notice.job_name,
                    "status": notice.status,
                    "error": notice.error,
                }))
                .map_err(|e| e.to_string())?;
                let mut spec = RequestSpec::new(reqwest::Method::POST, &target.target);
                spec.headers.insert(
                    reqwest::header::CONTENT_TYPE,
                    reqwest::header::HeaderValue::from_static("application/json"),
                );
                spec.body = Some(body.into());
                let options = EgressOptions {
                    connect_timeout: Duration::from_secs(10),
                    timeout: Some(Duration::from_secs(10)),
                    read_timeout: None,
                    max_redirects: 0,
                    follow_redirects: false,
                };
                let res = egret_egress::send(&self.policy, self.resolver.as_ref(), &options, spec)
                    .await
                    .map_err(|e| e.to_string())?;
                if res.status().is_success() {
                    Ok(())
                } else {
                    Err(format!("webhook returned {}", res.status().as_u16()))
                }
            }
        }
    }
}
