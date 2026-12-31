//! Delivery of a dbt job's notifications: email through the workspace's SMTP settings (the
//! ones alerts use), a webhook through the egress guard (https only, vetted and pinned).

use egret_automation::deliver::email::{self, EmailError, EmailMessage};
use egret_automation::deliver::slack::{self, SlackError};
use egret_automation::deliver::slack_config::SlackConfigRepo;
use egret_automation::deliver::smtp_config::{SmtpConfig, SmtpConfigRepo};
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
    pub transport: Arc<dyn StepTransport>,
}

#[async_trait::async_trait]
pub trait StepTransport: Send + Sync {
    async fn deliver_webhook(
        &self,
        url: &str,
        signing_key: Option<&str>,
        body: Vec<u8>,
        policy: &SsrfPolicy,
        resolver: Arc<dyn Resolver>,
    ) -> Result<(), WebhookError>;

    async fn send_email(
        &self,
        config: &SmtpConfig,
        password: Option<String>,
        msg: &EmailMessage<'_>,
    ) -> Result<(), EmailError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RealTransport;

#[async_trait::async_trait]
impl StepTransport for RealTransport {
    async fn deliver_webhook(
        &self,
        url: &str,
        signing_key: Option<&str>,
        body: Vec<u8>,
        policy: &SsrfPolicy,
        resolver: Arc<dyn Resolver>,
    ) -> Result<(), WebhookError> {
        webhook::deliver_body(url, signing_key, body, policy, resolver.as_ref()).await
    }

    async fn send_email(
        &self,
        config: &SmtpConfig,
        password: Option<String>,
        msg: &EmailMessage<'_>,
    ) -> Result<(), EmailError> {
        email::send(config, password, msg).await
    }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailStepMessage {
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookStepRequest {
    pub url: String,
    pub signing_key: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedStep {
    Email(EmailStepMessage),
    Slack { channel: String, text: String },
    Webhook(WebhookStepRequest),
}

pub fn email_message<'a>(to: &'a [String], subject: &'a str, body: String) -> EmailMessage<'a> {
    EmailMessage {
        to,
        subject,
        body,
        html: None,
        attachments: Vec::new(),
    }
}

pub fn prepare_email_step(address: &str, notice: &RunNotice) -> EmailStepMessage {
    EmailStepMessage {
        to: vec![address.to_string()],
        subject: subject(notice),
        body: text(notice),
    }
}

pub fn prepare_webhook_step(
    url: &str,
    signing_key: Option<&str>,
    body: Vec<u8>,
) -> WebhookStepRequest {
    WebhookStepRequest {
        url: url.to_string(),
        signing_key: signing_key.map(str::to_string),
        body,
    }
}

pub fn prepare_step(dest: &StepDestination, notice: &RunNotice) -> PreparedStep {
    match dest {
        StepDestination::Email { address } => {
            PreparedStep::Email(prepare_email_step(address, notice))
        }
        StepDestination::Slack { channel } => PreparedStep::Slack {
            channel: channel.clone(),
            text: text(notice),
        },
        StepDestination::Webhook { url, signing_key } => PreparedStep::Webhook(
            prepare_webhook_step(url, signing_key.as_deref(), pipeline_webhook_body(notice)),
        ),
    }
}

impl DbtNotifier {
    async fn deliver_email(&self, workspace: Uuid, msg: &EmailStepMessage) -> Result<(), String> {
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
        self.deliver_email_message(&config, password, msg).await
    }

    async fn deliver_email_message(
        &self,
        config: &SmtpConfig,
        password: Option<String>,
        msg: &EmailStepMessage,
    ) -> Result<(), String> {
        self.transport
            .send_email(
                config,
                password,
                &email_message(&msg.to, &msg.subject, msg.body.clone()),
            )
            .await
            .map_err(|_| notify_code::SEND_FAILED.to_string())
    }

    async fn send_email(
        &self,
        workspace: Uuid,
        to: &str,
        notice: &RunNotice,
    ) -> Result<(), String> {
        self.deliver_email(workspace, &prepare_email_step(to, notice))
            .await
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

    pub async fn send_webhook_step(&self, req: &WebhookStepRequest) -> Result<(), &'static str> {
        if !req.url.starts_with("https://") {
            return Err(HOST_NOT_ALLOWED);
        }
        self.transport
            .deliver_webhook(
                &req.url,
                req.signing_key.as_deref(),
                req.body.clone(),
                &self.policy,
                self.resolver.clone(),
            )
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
                    keep_method: false,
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
        match prepare_step(dest, notice) {
            PreparedStep::Email(msg) => self.deliver_email(workspace, &msg).await,
            PreparedStep::Slack { channel, text } => self
                .send_slack_step(workspace, &channel, &text)
                .await
                .map_err(str::to_string),
            PreparedStep::Webhook(req) => {
                self.send_webhook_step(&req).await.map_err(str::to_string)
            }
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

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedWebhook {
        url: String,
        signing_key: Option<String>,
        body: Vec<u8>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedEmail {
        to: Vec<String>,
        subject: String,
        body: String,
        html_is_none: bool,
        attachments: usize,
    }

    #[derive(Default)]
    struct FakeTransport {
        webhooks: Mutex<Vec<RecordedWebhook>>,
        emails: Mutex<Vec<RecordedEmail>>,
        webhook_result: Mutex<Option<Result<(), WebhookError>>>,
        email_result: Mutex<Option<Result<(), EmailError>>>,
    }

    impl FakeTransport {
        fn new() -> Self {
            Self::default()
        }
    }

    #[async_trait::async_trait]
    impl StepTransport for FakeTransport {
        async fn deliver_webhook(
            &self,
            url: &str,
            signing_key: Option<&str>,
            body: Vec<u8>,
            _policy: &SsrfPolicy,
            _resolver: Arc<dyn Resolver>,
        ) -> Result<(), WebhookError> {
            self.webhooks.lock().unwrap().push(RecordedWebhook {
                url: url.to_string(),
                signing_key: signing_key.map(str::to_string),
                body,
            });
            self.webhook_result.lock().unwrap().take().unwrap_or(Ok(()))
        }

        async fn send_email(
            &self,
            _config: &SmtpConfig,
            _password: Option<String>,
            msg: &EmailMessage<'_>,
        ) -> Result<(), EmailError> {
            self.emails.lock().unwrap().push(RecordedEmail {
                to: msg.to.to_vec(),
                subject: msg.subject.to_string(),
                body: msg.body.clone(),
                html_is_none: msg.html.is_none(),
                attachments: msg.attachments.len(),
            });
            self.email_result.lock().unwrap().take().unwrap_or(Ok(()))
        }
    }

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
        notifier_with_transport(
            token,
            slack_result,
            resolver,
            allow_hosts,
            Arc::new(RealTransport),
        )
    }

    fn notifier_with_transport(
        token: Option<&str>,
        slack_result: Option<Result<(), SlackError>>,
        resolver: Arc<dyn Resolver>,
        allow_hosts: Vec<String>,
        transport: Arc<dyn StepTransport>,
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
                transport,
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
            .send_webhook_step(&prepare_webhook_step(
                &format!("http://{addr}/hook"),
                None,
                b"{}".to_vec(),
            ))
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
            .send_webhook_step(&prepare_webhook_step(
                "https://hooks.internal.test/x",
                None,
                b"{}".to_vec(),
            ))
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

    #[test]
    fn prepare_step_webhook_carries_the_signing_key_and_seven_field_body_and_hides_the_url_and_secret(
    ) {
        let url = "https://hooks.example.test/T0K3N";
        let key = "s3cr3t-value";
        let res = prepare_step(
            &StepDestination::Webhook {
                url: url.into(),
                signing_key: Some(key.into()),
            },
            &notice(),
        );
        let PreparedStep::Webhook(req) = res else {
            panic!("expected webhook");
        };
        assert_eq!(req.url, url);
        assert_eq!(req.signing_key.as_deref(), Some(key));
        let parsed: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            parsed,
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
        let body_text = String::from_utf8(req.body.clone()).unwrap();
        assert!(!body_text.contains(url), "{body_text}");
        assert!(!body_text.contains(key), "{body_text}");
    }

    #[test]
    fn prepare_step_webhook_without_a_secret_has_no_signing_key() {
        let res = prepare_step(
            &StepDestination::Webhook {
                url: "https://hooks.example.test/x".into(),
                signing_key: None,
            },
            &notice(),
        );
        let PreparedStep::Webhook(req) = res else {
            panic!("expected webhook");
        };
        assert_eq!(req.signing_key, None);
        let v: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            v.as_object().map(|o| o.len()),
            Some(7),
            "webhook body has exactly the seven contract fields"
        );
    }

    #[test]
    fn prepare_step_webhook_body_keeps_an_empty_and_a_2000_char_message_verbatim() {
        for message in [String::new(), "x".repeat(2000)] {
            let mut n = notice();
            n.message = Some(message.clone());
            let PreparedStep::Webhook(req) = prepare_step(
                &StepDestination::Webhook {
                    url: "https://h.test/hook".into(),
                    signing_key: Some("key".into()),
                },
                &n,
            ) else {
                panic!("expected webhook");
            };
            let v: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(v["message"], message);
        }
    }

    #[test]
    fn prepare_step_email_uses_the_exact_recipient_subject_and_body() {
        let address = "ops@example.test";
        let res = prepare_step(
            &StepDestination::Email {
                address: address.into(),
            },
            &notice(),
        );
        let PreparedStep::Email(msg) = res else {
            panic!("expected email");
        };
        assert_eq!(msg.to, vec![address.to_string()]);
        assert_eq!(msg.subject, "dbt pipeline daily_sales succeeded");
        assert!(msg.body.contains("dbt pipeline: daily_sales"));
        assert!(msg.body.contains("daily_sales for 2026-12-15"));
        assert!(msg.body.contains(&notice().run_id.to_string()));
    }

    #[test]
    fn prepare_step_email_keeps_empty_and_2000_char_message_in_the_body() {
        for message in [String::new(), "y".repeat(2000)] {
            let mut n = notice();
            n.message = Some(message.clone());
            let PreparedStep::Email(msg) = prepare_step(
                &StepDestination::Email {
                    address: "ops@example.test".into(),
                },
                &n,
            ) else {
                panic!("expected email");
            };
            assert!(msg.body.contains(&message));
        }
    }

    #[test]
    fn email_message_preserves_recipient_order() {
        let to = vec![
            "first@example.test".to_string(),
            "second@example.test".to_string(),
            "third@example.test".to_string(),
        ];
        let msg = email_message(&to, "subject", "body".into());
        assert_eq!(msg.to, to.as_slice());
        assert_eq!(msg.subject, "subject");
        assert_eq!(msg.body, "body");
        assert!(msg.html.is_none());
        assert!(msg.attachments.is_empty());
    }

    #[tokio::test]
    async fn send_step_webhook_gives_the_transport_the_key_and_exact_body() {
        let transport = Arc::new(FakeTransport::new());
        let (n, _) = notifier_with_transport(
            None,
            None,
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
            transport.clone(),
        );
        let key = "s3cr3t";
        let url = "https://hooks.example.test/T0K3N";
        n.send_step(
            Uuid::new_v4(),
            &StepDestination::Webhook {
                url: url.into(),
                signing_key: Some(key.into()),
            },
            &notice(),
        )
        .await
        .unwrap();
        let hooks = transport.webhooks.lock().unwrap();
        assert_eq!(hooks.len(), 1);
        let got = &hooks[0];
        assert_eq!(got.url, url);
        assert_eq!(got.signing_key.as_deref(), Some(key));
        assert_eq!(got.body, pipeline_webhook_body(&notice()));
        let parsed: Value = serde_json::from_slice(&got.body).unwrap();
        assert_eq!(
            parsed,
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
        assert_eq!(
            sign(got.signing_key.as_deref().unwrap(), &got.body),
            sign(key, &pipeline_webhook_body(&notice())),
            "the signature header deliver_body emits covers the exact bytes"
        );
    }

    #[tokio::test]
    async fn send_step_webhook_without_a_key_gives_the_transport_no_key() {
        let transport = Arc::new(FakeTransport::new());
        let (n, _) = notifier_with_transport(
            None,
            None,
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
            transport.clone(),
        );
        n.send_step(
            Uuid::new_v4(),
            &StepDestination::Webhook {
                url: "https://hooks.example.test/x".into(),
                signing_key: None,
            },
            &notice(),
        )
        .await
        .unwrap();
        let hooks = transport.webhooks.lock().unwrap();
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].signing_key, None);
        assert_eq!(hooks[0].body, pipeline_webhook_body(&notice()));
    }

    #[tokio::test]
    async fn send_step_webhook_maps_the_transport_error() {
        let transport = Arc::new(FakeTransport::new());
        let (n, _) = notifier_with_transport(
            None,
            None,
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
            transport.clone(),
        );
        let dest = StepDestination::Webhook {
            url: "https://hooks.example.test/x".into(),
            signing_key: None,
        };
        *transport.webhook_result.lock().unwrap() = Some(Err(WebhookError::Status(500)));
        let err = n
            .send_step(Uuid::new_v4(), &dest, &notice())
            .await
            .unwrap_err();
        assert_eq!(err, "webhook_status");

        *transport.webhook_result.lock().unwrap() =
            Some(Err(WebhookError::Transport("connection reset".into())));
        let err = n
            .send_step(Uuid::new_v4(), &dest, &notice())
            .await
            .unwrap_err();
        assert_eq!(err, "send_failed");
        assert!(!err.contains("connection reset"), "{err}");
    }

    #[tokio::test]
    async fn deliver_email_message_sends_the_prepared_recipient_subject_and_body() {
        let transport = Arc::new(FakeTransport::new());
        let (n, _) = notifier_with_transport(
            None,
            None,
            Arc::new(StaticDns("127.0.0.1:1".parse().unwrap())),
            Vec::new(),
            transport.clone(),
        );
        let config = SmtpConfig {
            workspace_id: Uuid::new_v4(),
            host: "smtp.example.test".into(),
            port: 587,
            username: None,
            from_address: "alerts@example.test".into(),
            from_name: None,
            tls_mode: "starttls".into(),
            password_secret_id: None,
            updated_at: chrono::Utc::now(),
        };
        let msg = prepare_email_step("ops@example.test", &notice());
        n.deliver_email_message(&config, Some("pw".into()), &msg)
            .await
            .unwrap();
        let emails = transport.emails.lock().unwrap();
        assert_eq!(emails.len(), 1);
        assert_eq!(emails[0].to, vec!["ops@example.test".to_string()]);
        assert_eq!(emails[0].subject, "dbt pipeline daily_sales succeeded");
        assert_eq!(
            emails[0].body,
            "dbt pipeline: daily_sales\nstatus: success\nrun: 6f3c0000-0000-4000-8000-000000000001\ndaily_sales for 2026-12-15\n"
        );
        assert_ne!(emails[0].subject, emails[0].body);
        assert!(
            emails[0].html_is_none && emails[0].attachments == 0,
            "email_message is plain text with no attachments"
        );
    }
}
