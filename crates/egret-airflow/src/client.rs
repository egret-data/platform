//! Calls to the API of an instance (`/api/v2`).
//!
//! An instance runs the code of its DAG authors, so nothing it answers is trusted: the address
//! comes from the namespace and service name alone, no redirect or proxy is followed, every
//! call has a time limit, the answer is cut off at a size limit while it is read and is never
//! decompressed, and its text is shortened and stripped of control and invisible formatting
//! characters. No token reaches the log.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde::Deserialize;

use crate::ApiToken;

const PORT: u16 = 8080;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 64 * 1024;
const MAX_TEXT: usize = 64;
const MAX_LOGGED: usize = 512;

/// Why a call failed. It holds nothing the instance wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    #[error("the Airflow API cannot be reached")]
    Unreachable,
    #[error("the Airflow API did not answer in time")]
    Timeout,
    #[error("the Airflow API answered with a redirect")]
    Redirect,
    #[error("the Airflow API answered with status {0}")]
    Status(u16),
    #[error("the Airflow API's answer is too large")]
    TooLarge,
    #[error("the Airflow API's answer is compressed, which was not asked for")]
    Encoded,
    #[error("the Airflow API's answer is not as expected")]
    Malformed,
}

/// Where an instance's API is: a namespace and a service name, each one DNS label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceService {
    namespace: String,
    service: String,
}

impl InstanceService {
    /// `None` when either is not a DNS label.
    pub fn new(namespace: &str, service: &str) -> Option<Self> {
        let label = |s: &str| {
            (1..=63).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !s.starts_with('-')
                && !s.ends_with('-')
        };
        (label(namespace) && label(service)).then(|| Self {
            namespace: namespace.into(),
            service: service.into(),
        })
    }

    fn host(&self) -> String {
        format!("{}.{}.svc", self.service, self.namespace)
    }

    fn base(&self) -> String {
        format!("http://{}:{PORT}", self.host())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ComponentHealth {
    pub status: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Health {
    pub metadatabase: Option<ComponentHealth>,
    pub scheduler: Option<ComponentHealth>,
    pub triggerer: Option<ComponentHealth>,
    pub dag_processor: Option<ComponentHealth>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    pub version: String,
}

pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    timeout: Duration,
}

impl ApiClient {
    pub fn new(service: &InstanceService) -> Result<Self, ApiError> {
        Self::build(service, None)
    }

    /// For a test against a real instance outside a cluster: the service's name resolves to
    /// `address`.
    #[doc(hidden)]
    pub fn resolving(service: &InstanceService, address: IpAddr) -> Result<Self, ApiError> {
        Self::build(service, Some(address))
    }

    fn build(service: &InstanceService, address: Option<IpAddr>) -> Result<Self, ApiError> {
        // The `no_*` calls hold also when another crate of the build turns a decoder on.
        let mut http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .http1_only()
            .connect_timeout(CONNECT_TIMEOUT);
        if let Some(address) = address {
            http = http.resolve(&service.host(), SocketAddr::new(address, PORT));
        }
        Ok(Self {
            http: http.build().map_err(|_| ApiError::Unreachable)?,
            base: service.base(),
            timeout: TIMEOUT,
        })
    }

    pub async fn health(&self) -> Result<Health, ApiError> {
        #[derive(Deserialize)]
        struct Component {
            status: Option<String>,
        }
        #[derive(Deserialize)]
        struct Body {
            metadatabase: Option<Component>,
            scheduler: Option<Component>,
            triggerer: Option<Component>,
            dag_processor: Option<Component>,
        }
        let body: Body = self.get_json("/api/v2/monitor/health").await?;
        let component = |c: Option<Component>| {
            c.and_then(|c| c.status)
                .map(|s| ComponentHealth { status: plain(&s) })
        };
        Ok(Health {
            metadatabase: component(body.metadatabase),
            scheduler: component(body.scheduler),
            triggerer: component(body.triggerer),
            dag_processor: component(body.dag_processor),
        })
    }

    pub async fn version(&self) -> Result<Version, ApiError> {
        #[derive(Deserialize)]
        struct Body {
            version: String,
        }
        let body: Body = self.get_json("/api/v2/version").await?;
        Ok(Version {
            version: plain(&body.version),
        })
    }

    /// Whether the instance accepts this token (401 or 403: it does not).
    pub async fn accepts(&self, token: &ApiToken) -> Result<bool, ApiError> {
        match self.get("/api/v2/dags?limit=1", Some(token)).await {
            Ok(_) => Ok(true),
            Err(ApiError::Status(401 | 403)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        let body = self.get(path, None).await?;
        serde_json::from_slice(&body).map_err(|_| {
            log_body(path, 200, &body);
            ApiError::Malformed
        })
    }

    /// The body of a 2xx answer, no longer than [`MAX_BODY`].
    async fn get(&self, path: &str, token: Option<&ApiToken>) -> Result<Vec<u8>, ApiError> {
        let mut request = self
            .http
            .get(format!("{}{path}", self.base))
            .timeout(self.timeout)
            .header(reqwest::header::ACCEPT_ENCODING, "identity");
        if let Some(token) = token {
            request = request.bearer_auth(token.expose());
        }
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(ApiError::Redirect);
        }
        let encoded = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .is_some_and(|v| v != "identity");
        let declared_too_large = response
            .content_length()
            .is_some_and(|l| l > MAX_BODY as u64);
        let mut body = Vec::new();
        let read = async {
            if encoded {
                return Err(ApiError::Encoded);
            }
            if declared_too_large {
                return Err(ApiError::TooLarge);
            }
            while let Some(chunk) = response.chunk().await.map_err(failure)? {
                if body.len() + chunk.len() > MAX_BODY {
                    return Err(ApiError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(())
        }
        .await;
        if !status.is_success() {
            // The answer to a call with a token may repeat it.
            let shown: &[u8] = if token.is_some() { &[] } else { &body };
            log_body(path, status.as_u16(), shown);
            return Err(ApiError::Status(status.as_u16()));
        }
        read.map(|()| body)
    }
}

fn failure(error: reqwest::Error) -> ApiError {
    if error.is_timeout() {
        ApiError::Timeout
    } else if error.is_connect() {
        ApiError::Unreachable
    } else {
        ApiError::Malformed
    }
}

/// An instance's text without control characters and without those that reorder or hide text
/// (bidi controls, zero-width and other invisible formatting characters).
fn visible(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().filter(|&c| {
        !c.is_control()
            && !matches!(c,
                '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
    })
}

/// An instance's text as plain text, at most [`MAX_TEXT`] characters.
fn plain(text: &str) -> String {
    visible(text).take(MAX_TEXT).collect()
}

/// The start of an answer as it may be logged. Whatever looks like a token (an instance may
/// have kept one from an earlier call) is masked before the cut, so that no part of it stays.
fn logged(body: &[u8]) -> String {
    let text: String = visible(&String::from_utf8_lossy(body)).collect();
    let mut rest = text.as_str();
    let mut masked = String::new();
    while let Some(at) = rest.find("eyJ") {
        masked.push_str(&rest[..at]);
        masked.push_str("[token]");
        rest =
            rest[at..].trim_start_matches(|c: char| c.is_ascii_alphanumeric() || "_-.".contains(c));
    }
    masked.push_str(rest);
    masked.chars().take(MAX_LOGGED).collect()
}

/// The start of an unexpected answer, for the server's log only, escaped onto one line.
fn log_body(path: &str, status: u16, body: &[u8]) {
    tracing::warn!(
        path,
        status,
        body = ?logged(body),
        "unexpected answer from an Airflow API"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Answers every connection with `head`, then `chunk` `times` times (`None`: for ever),
    /// then holds or closes. Returns the address and what was received.
    async fn server(
        head: &'static str,
        chunk: &'static [u8],
        times: Option<usize>,
        hold: bool,
    ) -> (String, Arc<std::sync::Mutex<String>>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let (s, c) = (seen.clone(), connections.clone());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                c.fetch_add(1, Ordering::SeqCst);
                let s = s.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    s.lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n]));
                    let _ = stream.write_all(head.as_bytes()).await;
                    let mut sent = 0;
                    while times.is_none_or(|t| sent < t) {
                        if stream.write_all(chunk).await.is_err() {
                            return;
                        }
                        sent += 1;
                    }
                    if hold {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                });
            }
        });
        (base, seen, connections)
    }

    fn client(base: String) -> ApiClient {
        ApiClient {
            base,
            timeout: Duration::from_millis(1500),
            ..ApiClient::new(&InstanceService::new("ns", "api").unwrap()).unwrap()
        }
    }

    async fn answers(head: &'static str, body: &'static str) -> Result<Version, ApiError> {
        let (base, _, _) = server(head, body.as_bytes(), Some(1), false).await;
        client(base).version().await
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";

    #[test]
    fn the_address_comes_from_two_labels_only() {
        let s = InstanceService::new("airflow-prod", "api-server").unwrap();
        assert_eq!(s.base(), "http://api-server.airflow-prod.svc:8080");
        for bad in [
            "",
            "a.b",
            "a/b",
            "a@b",
            "a:1",
            "a b",
            "A",
            "-a",
            "a-",
            "a#",
            "a?x",
            "%2e",
            &"a".repeat(64),
        ] {
            assert!(InstanceService::new(bad, "api").is_none(), "{bad:?}");
            assert!(InstanceService::new("ns", bad).is_none(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn health_and_version_are_read_and_their_text_is_cut() {
        let (base, seen, _) = server(
            OK,
            br#"{"metadatabase":{"status":"healthy"},"scheduler":{"status":"un\u001b[31mhealthy\nx","latest_scheduler_heartbeat":null},"triggerer":{"status":null},"more":1}"#,
            Some(1),
            false,
        )
        .await;
        let health = client(base).health().await.unwrap();
        assert_eq!(health.metadatabase.unwrap().status, "healthy");
        assert_eq!(health.scheduler.unwrap().status, "un[31mhealthyx");
        assert_eq!((health.triggerer, health.dag_processor), (None, None));
        let request = seen.lock().unwrap().clone();
        assert!(request.starts_with("GET /api/v2/monitor/health HTTP/1.1\r\n"));
        assert!(request.contains("accept-encoding: identity"));
        assert!(!request.contains("authorization"));

        let long: &'static str =
            Box::leak(format!(r#"{{"version":"{}"}}"#, "é".repeat(500)).into_boxed_str());
        assert_eq!(answers(OK, long).await.unwrap().version, "é".repeat(64));
        assert_eq!(answers(OK, "<html>").await, Err(ApiError::Malformed));
        assert_eq!(
            answers(OK, r#"{"version":7}"#).await,
            Err(ApiError::Malformed)
        );
    }

    #[tokio::test]
    async fn an_answer_without_a_length_that_never_ends_is_cut_off() {
        let (base, _, _) = server(OK, &[b'a'; 4096], None, false).await;
        assert_eq!(client(base).version().await, Err(ApiError::TooLarge));
        // A declared length over the limit is refused before the body is read.
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 10000000\r\n\r\n";
        assert_eq!(answers(head, "").await, Err(ApiError::TooLarge));
    }

    #[tokio::test]
    async fn an_answer_that_stops_half_way_times_out() {
        let (base, _, _) = server(OK, b"{", Some(1), true).await;
        assert_eq!(client(base).version().await, Err(ApiError::Timeout));
        let (base, _, _) = server("", b"", Some(0), true).await;
        assert_eq!(client(base).version().await, Err(ApiError::Timeout));
    }

    #[tokio::test]
    async fn a_compressed_answer_is_not_unpacked() {
        let head = "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n";
        assert_eq!(answers(head, "\u{1f}\u{8}").await, Err(ApiError::Encoded));
    }

    #[tokio::test]
    async fn a_redirect_to_another_host_is_not_followed() {
        let (elsewhere, _, reached) = server(OK, br#"{"version":"x"}"#, Some(1), false).await;
        let head: &'static str = Box::leak(
            format!("HTTP/1.1 302 Found\r\nLocation: {elsewhere}/api/v2/version\r\nContent-Length: 0\r\n\r\n")
                .into_boxed_str(),
        );
        assert_eq!(answers(head, "").await, Err(ApiError::Redirect));
        assert_eq!(reached.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn errors_carry_no_body() {
        let head = "HTTP/1.1 500 No\r\nConnection: close\r\n\r\n";
        let error = answers(head, "password=hunter2").await.unwrap_err();
        assert_eq!(error, ApiError::Status(500));
        assert!(!format!("{error} {error:?}").contains("hunter2"));
        assert_eq!(
            client("http://127.0.0.1:1".into()).version().await,
            Err(ApiError::Unreachable)
        );
    }

    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Log {
        fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let log = self.clone();
            tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_writer(move || log.clone())
                    .finish(),
            )
        }
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    /// Characters that reorder or hide text on a page or in a log.
    const HIDDEN: &str = "\u{ad}\u{61c}\u{180e}\u{200b}\u{200d}\u{200f}\u{2028}\u{202e}\u{2060}\u{2066}\u{2069}\u{feff}\u{fff9}\u{e0041}";

    #[tokio::test]
    async fn text_for_a_page_has_no_hidden_characters() {
        let body: &'static str =
            Box::leak(format!(r#"{{"version":"3.{HIDDEN}4 é"}}"#).into_boxed_str());
        assert_eq!(answers(OK, body).await.unwrap().version, "3.4 é");
    }

    #[tokio::test]
    async fn only_the_start_of_an_unexpected_answer_is_logged() {
        let log = Log::default();
        let _guard = log.capture();
        let body: &'static str =
            Box::leak(format!("start{HIDDEN}-shown {}the-end", "x".repeat(2000)).into_boxed_str());
        assert_eq!(answers(OK, body).await, Err(ApiError::Malformed));
        let text = log.text();
        assert!(text.contains("start-shown xxx"), "{text}");
        assert!(!text.contains("the-end"), "{text}");
        assert!(text.matches('x').count() <= MAX_LOGGED, "{text}");
        assert!(!text.contains("\\u{"), "{text}");
    }

    #[tokio::test]
    async fn a_token_an_instance_sends_back_is_not_logged() {
        const TOKEN: &str = "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJ1In0.c2lnbmF0dXJl";
        let log = Log::default();
        let _guard = log.capture();
        // The answer to the call that carried the token.
        let head = "HTTP/1.1 500 No\r\nConnection: close\r\n\r\n";
        let (base, _, _) = server(head, b"you sent opaque-value", Some(1), false).await;
        let token = ApiToken::for_test("opaque-value");
        assert!(client(base).accepts(&token).await.is_err());
        assert!(log.text().contains("500"), "{}", log.text());
        assert!(!log.text().contains("opaque-value"), "{}", log.text());
        // A token it kept, in the answer to a later call.
        let body: &'static str =
            Box::leak(format!("seen before: Bearer {TOKEN}\"").into_boxed_str());
        assert!(answers(OK, body).await.is_err());
        // One that starts just before the cut.
        let body: &'static str =
            Box::leak(format!("{} {TOKEN}", "-".repeat(MAX_LOGGED - 12)).into_boxed_str());
        assert!(answers(OK, body).await.is_err());
        let text = log.text();
        assert!(text.contains("seen before"), "{text}");
        assert!(!text.contains("eyJ"), "{text}");
    }

    /// nextest gives each test its own process, so the variables reach no other test.
    #[tokio::test]
    async fn a_proxy_of_the_environment_is_not_used() {
        let (proxy, _, reached) = server(OK, br#"{"version":"x"}"#, Some(1), false).await;
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
        std::env::set_var("HTTP_PROXY", &proxy);
        std::env::set_var("http_proxy", &proxy);
        let answer = client("http://api.ns.svc:8080".into()).version().await;
        std::env::remove_var("HTTP_PROXY");
        std::env::remove_var("http_proxy");
        assert!(answer.is_err(), "{answer:?}");
        assert_eq!(reached.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_token_is_accepted_or_refused() {
        for (head, want) in [
            (OK, Ok(true)),
            ("HTTP/1.1 401 No\r\nContent-Length: 0\r\n\r\n", Ok(false)),
            ("HTTP/1.1 403 No\r\nContent-Length: 0\r\n\r\n", Ok(false)),
            (
                "HTTP/1.1 500 No\r\nContent-Length: 0\r\n\r\n",
                Err(ApiError::Status(500)),
            ),
        ] {
            let (base, seen, _) = server(head, b"{}", Some(1), false).await;
            let token = ApiToken::for_test("abc.def.ghi");
            assert_eq!(client(base).accepts(&token).await, want);
            let request = seen.lock().unwrap().clone();
            assert!(
                request.contains("authorization: Bearer abc.def.ghi"),
                "{request}"
            );
        }
    }
}
