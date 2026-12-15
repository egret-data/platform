//! Delivery of a dbt job's notifications: email through the workspace's SMTP settings (the
//! ones alerts use), a webhook through the egress guard (https only, vetted and pinned).

use egret_automation::deliver::email::{self, EmailMessage};
use egret_automation::deliver::slack::{self, SlackError};
use egret_automation::deliver::slack_config::SlackConfigRepo;
use egret_automation::deliver::smtp_config::SmtpConfigRepo;
use egret_automation::deliver::webhook::{self, WebhookError};
use egret_dbt::pipeline_notify::{notify_code, StepDestination};
use egret_dbt::{RunNotice, RunNotifier};
use egret_dbt_api::{DbtNotifyKind, DbtNotifyTarget};
use egret_egress::{EgressOptions, RequestSpec, Resolver, SsrfPolicy};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const SLACK_UNAVAILABLE: &str = "slack_unavailable";
const SLACK_REJECTED: &str = "slack_rejected";
const HOST_NOT_ALLOWED: &str = "host_not_allowed";
const WEBHOOK_STATUS: &str = "webhook_status";

pub struct DbtNotifier {
    pub smtp: SmtpConfigRepo,
    pub policy: SsrfPolicy,
    pub resolver: Arc<dyn Resolver>,
    pub slack_tokens: Arc<dyn SlackTokens>,
    pub slack: Arc<dyn SlackSender>,
}

#[async_trait::async_trait]
pub trait SlackTokens: Send + Sync {
    async fn token(&self, workspace: Uuid) -> Option<String>;
}

#[async_trait::async_trait]
impl SlackTokens for SlackConfigRepo {
    async fn token(&self, workspace: Uuid) -> Option<String> {
        self.resolve_token(workspace).await
    }
}

#[async_trait::async_trait]
pub trait SlackSender: Send + Sync {
    async fn post(&self, token: &str, channel: &str, text: &str) -> Result<(), SlackError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RealSlack;

#[async_trait::async_trait]
impl SlackSender for RealSlack {
    async fn post(&self, token: &str, channel: &str, text: &str) -> Result<(), SlackError> {
        slack::deliver(token, channel, text).await
    }
}

/// The body a pipeline webhook notify step sends. Field names are a receiver contract.
/// A notice without a step (a job notification, never a pipeline step) writes an empty string.
pub fn pipeline_webhook_body(notice: &RunNotice) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "event": "dbt.pipeline.finished",
        "pipeline": notice.job_name,
        "step": notice.step.as_deref().unwrap_or(""),
        "run_id": notice.run_id,
        "status": notice.status,
        "message": notice.message,
        "error": notice.error,
    }))
    .expect("a JSON object of strings serializes")
}

fn webhook_error_code(e: WebhookError) -> &'static str {
    match e {
        WebhookError::Destination(_) => HOST_NOT_ALLOWED,
        WebhookError::Status(_) => WEBHOOK_STATUS,
        WebhookError::Transport(_) => notify_code::SEND_FAILED,
    }
}

impl DbtNotifier {
    async fn send_email(
        &self,
        workspace: Uuid,
        to: &str,
        notice: &RunNotice,
    ) -> Result<(), String> {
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
        let to = [to.to_string()];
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

    pub async fn send_slack_step(
        &self,
        workspace: Uuid,
        channel: &str,
        text: &str,
    ) -> Result<(), &'static str> {
        let Some(token) = self.slack_tokens.token(workspace).await else {
            return Err(SLACK_UNAVAILABLE);
        };
        match self.slack.post(&token, channel, text).await {
            Ok(()) => Ok(()),
            Err(SlackError::Status(_) | SlackError::Rejected(_)) => Err(SLACK_REJECTED),
            Err(SlackError::NoToken) => Err(SLACK_UNAVAILABLE),
            Err(SlackError::Transport(_)) => Err(notify_code::SEND_FAILED),
        }
    }

    pub async fn send_webhook_step(
        &self,
        url: &str,
        signing_key: Option<&str>,
        body: Vec<u8>,
    ) -> Result<(), &'static str> {
        if !url.starts_with("https://") {
            return Err(HOST_NOT_ALLOWED);
        }
        webhook::deliver_body(url, signing_key, body, &self.policy, self.resolver.as_ref())
            .await
            .map_err(webhook_error_code)
    }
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
            DbtNotifyKind::Email => self.send_email(workspace, &target.target, notice).await,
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

    async fn send_step(
        &self,
        workspace: Uuid,
        dest: &StepDestination,
        notice: &RunNotice,
    ) -> Result<(), String> {
        match dest {
            StepDestination::Email { address } => self.send_email(workspace, address, notice).await,
            StepDestination::Slack { channel } => self
                .send_slack_step(workspace, channel, &text(notice))
                .await
                .map_err(str::to_string),
            StepDestination::Webhook { url, signing_key } => self
                .send_webhook_step(url, signing_key.as_deref(), pipeline_webhook_body(notice))
                .await
                .map_err(str::to_string),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_automation::deliver::slack::SlackError;
    use egret_automation::deliver::webhook::{deliver_body, sign, WebhookError};
    use egret_dbt::RunNotice;
    use serde_json::{json, Value};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct FakeTokens(Option<String>);

    #[async_trait::async_trait]
    impl SlackTokens for FakeTokens {
        async fn token(&self, _ws: Uuid) -> Option<String> {
            self.0.clone()
        }
    }

    type SlackCalls = Arc<Mutex<Vec<(String, String, String)>>>;

    struct FakeSlack {
        result: Mutex<Option<Result<(), SlackError>>>,
        calls: SlackCalls,
    }

    #[async_trait::async_trait]
    impl SlackSender for FakeSlack {
        async fn post(&self, token: &str, channel: &str, text: &str) -> Result<(), SlackError> {
            self.calls.lock().unwrap().push((
                token.to_string(),
                channel.to_string(),
                text.to_string(),
            ));
            self.result.lock().unwrap().take().unwrap_or(Ok(()))
        }
    }

    struct StaticDns(SocketAddr);

    #[async_trait::async_trait]
    impl Resolver for StaticDns {
        async fn resolve(
            &self,
            _host: &str,
            _port: u16,
        ) -> Result<Vec<SocketAddr>, std::io::Error> {
            Ok(vec![self.0])
        }
    }

    struct CountingDns(Arc<AtomicUsize>, SocketAddr);

    #[async_trait::async_trait]
    impl Resolver for CountingDns {
        async fn resolve(
            &self,
            _host: &str,
            _port: u16,
        ) -> Result<Vec<SocketAddr>, std::io::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(vec![self.1])
        }
    }

    const OK_RESPONSE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    fn is_complete(buf: &[u8]) -> bool {
        let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            return false;
        };
        let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
        let len = head
            .lines()
            .find_map(|l| {
                l.strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        buf.len() >= pos + 4 + len
    }

    async fn receiver_once(response: String) -> (SocketAddr, Arc<Mutex<Vec<u8>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let received2 = received.clone();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0u8; 65536];
                let mut data = Vec::new();
                loop {
                    match tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf))
                        .await
                    {
                        Ok(Ok(0)) | Err(_) => break,
                        Ok(Ok(n)) => {
                            data.extend_from_slice(&buf[..n]);
                            if is_complete(&data) {
                                break;
                            }
                        }
                        Ok(Err(_)) => break,
                    }
                }
                received2.lock().unwrap().extend_from_slice(&data);
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });
        (addr, received)
    }

    fn split_http(raw: &[u8]) -> (String, &[u8]) {
        let pos = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("headers end");
        (
            String::from_utf8_lossy(&raw[..pos]).to_string(),
            &raw[pos + 4..],
        )
    }

    fn header(head: &str, name: &str) -> Option<String> {
        head.lines().skip(1).find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
    }

    fn notice() -> RunNotice {
        RunNotice {
            run_id: Uuid::parse_str("6f3c0000-0000-4000-8000-000000000001").unwrap(),
            job_id: None,
            job_name: "daily_sales".into(),
            pipeline: true,
            message: Some("daily_sales for 2026-12-15".into()),
            status: "success".into(),
            error: None,
            step: Some("tell_pager".into()),
        }
    }

    fn spec_code(code: &str) {
        assert!(
            matches!(
                code,
                "slack_unavailable"
                    | "slack_rejected"
                    | "host_not_allowed"
                    | "webhook_status"
                    | "secret_not_permitted"
                    | "secret_not_found"
                    | "send_failed"
            ),
            "not a spec code: {code}"
        );
    }

    fn notifier(
        token: Option<&str>,
        slack_result: Option<Result<(), SlackError>>,
        resolver: Arc<dyn Resolver>,
        allow_hosts: Vec<String>,
    ) -> (DbtNotifier, SlackCalls) {
        let db =
            egret_metastore::Db::connect_lazy("postgres://egret:egret@127.0.0.1:1/egret").unwrap();
        let secrets = egret_secrets::SecretStore::new(db.clone(), None);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let slack = FakeSlack {
            result: Mutex::new(slack_result),
            calls: calls.clone(),
        };
        (
            DbtNotifier {
                smtp: SmtpConfigRepo::new(db, secrets),
                policy: SsrfPolicy { allow_hosts },
                resolver,
                slack_tokens: Arc::new(FakeTokens(token.map(str::to_string))),
                slack: Arc::new(slack),
            },
            calls,
        )
    }

    #[test]
    fn pipeline_webhook_body_writes_an_empty_step_when_the_notice_has_none() {
        let mut n = notice();
        n.step = None;
        let v: Value = serde_json::from_slice(&pipeline_webhook_body(&n)).unwrap();
        assert_eq!(v["step"], "");
    }

    #[test]
    fn pipeline_webhook_body_has_exactly_the_documented_keys() {
        let v: Value = serde_json::from_slice(&pipeline_webhook_body(&notice())).unwrap();
        assert_eq!(
            v,
            json!({
                "event": "dbt.pipeline.finished",
                "pipeline": "daily_sales",
                "step": "tell_pager",
                "run_id": "6f3c0000-0000-4000-8000-000000000001",
                "status": "success",
                "message": "daily_sales for 2026-12-15",
                "error": null
            })
        );
    }

    #[tokio::test]
    async fn deliver_body_signs_the_exact_bytes_and_omits_the_header_when_unsigned() {
        let (addr, received) = receiver_once(OK_RESPONSE.into()).await;
        let policy = SsrfPolicy {
            allow_hosts: vec!["127.0.0.1".into()],
        };
        let body = pipeline_webhook_body(&notice());
        let key = "s3cr3t";
        deliver_body(
            &format!("http://{addr}/hook"),
            Some(key),
            body.clone(),
            &policy,
            &StaticDns(addr),
        )
        .await
        .unwrap();
        let raw = received.lock().unwrap().clone();
        let (head, got_body) = split_http(&raw);
        assert_eq!(got_body, &body[..]);
        assert_eq!(
            header(&head, "X-Egret-Signature").as_deref(),
            Some(sign(key, got_body).as_str())
        );

        let (addr, received) = receiver_once(OK_RESPONSE.into()).await;
        deliver_body(
            &format!("http://{addr}/hook"),
            None,
            body.clone(),
            &policy,
            &StaticDns(addr),
        )
        .await
        .unwrap();
        let raw = received.lock().unwrap().clone();
        let (head, _) = split_http(&raw);
        assert_eq!(header(&head, "X-Egret-Signature"), None);
    }

    #[tokio::test]
    async fn a_non_success_status_maps_to_webhook_status_and_a_redirect_is_not_followed() {
        let (addr, _) = receiver_once(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .into(),
        )
        .await;
        let policy = SsrfPolicy {
            allow_hosts: vec!["127.0.0.1".into()],
        };
        let err = deliver_body(
            &format!("http://{addr}/hook"),
            None,
            b"{}".to_vec(),
            &policy,
            &StaticDns(addr),
        )
        .await
        .unwrap_err();
        assert!(matches!(&err, WebhookError::Status(500)), "{err:?}");
        assert_eq!(webhook_error_code(err), "webhook_status");

        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target.local_addr().unwrap();
        let target_hit = Arc::new(AtomicBool::new(false));
        let hit = target_hit.clone();
        tokio::spawn(async move {
            if tokio::time::timeout(Duration::from_millis(800), target.accept())
                .await
                .is_ok()
            {
                hit.store(true, Ordering::SeqCst);
            }
        });
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (addr, _) = receiver_once(response).await;
        let err = deliver_body(
            &format!("http://{addr}/hook"),
            None,
            b"{}".to_vec(),
            &policy,
            &StaticDns(addr),
        )
        .await
        .unwrap_err();
        assert!(matches!(&err, WebhookError::Status(302)), "{err:?}");
        assert_eq!(webhook_error_code(err), "webhook_status");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "a redirect was followed"
        );
    }

    #[tokio::test]
    async fn a_plain_http_or_private_webhook_is_host_not_allowed_and_sends_nothing() {
        let (addr, received) = receiver_once(OK_RESPONSE.into()).await;
        let (n, _) = notifier(
            None,
            None,
            Arc::new(StaticDns(addr)),
            vec!["127.0.0.1".into()],
        );
        let err = n
            .send_webhook_step(&format!("http://{addr}/hook"), None, b"{}".to_vec())
            .await
            .unwrap_err();
        assert_eq!(err, "host_not_allowed");
        spec_code(err);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(received.lock().unwrap().is_empty());

        let resolved = Arc::new(AtomicUsize::new(0));
        let private = "10.0.0.1".parse().unwrap();
        let (n, _) = notifier(
            None,
            None,
            Arc::new(CountingDns(resolved.clone(), SocketAddr::new(private, 443))),
            Vec::new(),
        );
        let err = n
            .send_webhook_step("https://hooks.internal.test/x", None, b"{}".to_vec())
            .await
            .unwrap_err();
        assert_eq!(err, "host_not_allowed");
        assert!(
            resolved.load(Ordering::SeqCst) >= 1,
            "the guard vetted the host"
        );
    }

    #[tokio::test]
    async fn slack_without_a_token_does_not_call_the_sender() {
        let (n, calls) = notifier(
            None,
            Some(Err(SlackError::Rejected("channel_not_found".into()))),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        let err = n
            .send_slack_step(Uuid::new_v4(), "#ops", "hello")
            .await
            .unwrap_err();
        assert_eq!(err, "slack_unavailable");
        spec_code(err);
        assert!(calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn slack_rejection_is_a_code_that_never_carries_slacks_reason() {
        let (n, calls) = notifier(
            Some("xoxb-secret"),
            Some(Err(SlackError::Rejected("channel_not_found".into()))),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        let err = n
            .send_slack_step(Uuid::new_v4(), "#ops", "hello")
            .await
            .unwrap_err();
        assert_eq!(err, "slack_rejected");
        assert!(!err.contains("channel_not_found"), "{err}");
        spec_code(err);
        assert_eq!(calls.lock().unwrap().len(), 1);

        let (n, _) = notifier(
            Some("xoxb-secret"),
            Some(Err(SlackError::Status(500))),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        let err = n
            .send_slack_step(Uuid::new_v4(), "#ops", "hello")
            .await
            .unwrap_err();
        assert_eq!(err, "slack_rejected");

        let (n, _) = notifier(
            Some("xoxb-secret"),
            Some(Err(SlackError::Transport("connection reset".into()))),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        let err = n
            .send_slack_step(Uuid::new_v4(), "#ops", "hello")
            .await
            .unwrap_err();
        assert_eq!(err, "send_failed");
        assert!(!err.contains("connection reset"), "{err}");
    }

    #[tokio::test]
    async fn slack_ok_sends_the_channel_and_text_without_the_token() {
        let ntc = notice();
        let msg = text(&ntc);
        let (n, calls) = notifier(
            Some("xoxb-secret"),
            Some(Ok(())),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        n.send_slack_step(Uuid::new_v4(), "#data-alerts", &msg)
            .await
            .unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "xoxb-secret");
        assert_eq!(calls[0].1, "#data-alerts");
        assert!(
            calls[0].2.contains("daily_sales for 2026-12-15"),
            "{}",
            calls[0].2
        );
        assert!(
            calls[0].2.contains(&ntc.run_id.to_string()),
            "{}",
            calls[0].2
        );
        assert!(!calls[0].2.contains("xoxb-secret"), "{}", calls[0].2);
    }
    #[tokio::test]
    async fn send_step_slack_ok_uses_the_step_helper_and_the_notice_text() {
        let ntc = notice();
        let (n, calls) = notifier(
            Some("xoxb-secret"),
            Some(Ok(())),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        n.send_step(
            Uuid::new_v4(),
            &StepDestination::Slack {
                channel: "#data-alerts".into(),
            },
            &ntc,
        )
        .await
        .unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "xoxb-secret");
        assert_eq!(calls[0].1, "#data-alerts");
        assert!(
            calls[0].2.contains("daily_sales for 2026-12-15"),
            "{}",
            calls[0].2
        );
        assert!(
            calls[0].2.contains(&ntc.run_id.to_string()),
            "{}",
            calls[0].2
        );
        assert!(!calls[0].2.contains("xoxb-secret"), "{}", calls[0].2);
    }

    #[tokio::test]
    async fn send_step_slack_without_a_token_is_slack_unavailable() {
        let (n, calls) = notifier(
            None,
            Some(Ok(())),
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        let err = n
            .send_step(
                Uuid::new_v4(),
                &StepDestination::Slack {
                    channel: "#ops".into(),
                },
                &notice(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, "slack_unavailable");
        assert!(calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn send_step_webhook_refuses_plain_http() {
        let (n, _) = notifier(
            None,
            None,
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            vec!["127.0.0.1".into()],
        );
        let err = n
            .send_step(
                Uuid::new_v4(),
                &StepDestination::Webhook {
                    url: "http://127.0.0.1:1/hook".into(),
                    signing_key: Some("PAGER_KEY".into()),
                },
                &notice(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, "host_not_allowed");
    }

    #[tokio::test]
    async fn send_step_email_still_uses_the_existing_email_path() {
        let (n, _) = notifier(
            None,
            None,
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
        );
        let err = n
            .send_step(
                Uuid::new_v4(),
                &StepDestination::Email {
                    address: "ops@example.test".into(),
                },
                &notice(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, "smtp_unavailable");
    }
}
