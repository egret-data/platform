//! R1.5 PR 2: the `http.request` step.
//!
//! One request through the shared egress guard (`egret-egress`): the host must resolve to
//! public addresses (or be on the operator allowlist), the vetted addresses are pinned, no
//! proxy is used, and every redirect hop is vetted again. The step runs as the environment's
//! run-as principal; it sends no credential of its own, only what the file spells out.
//!
//! `secret('NAME')` is read from the workspace's secrets, in header values and in the body
//! only (never in the URL: a URL is logged by the far side and by proxies). Whoever wrote the
//! file needs `workflow:use_secrets` (checked when the file is validated and released), and the
//! step asks again when it runs, before any secret is read: the person who made the release,
//! the person who requested its deployment and the run-as account must all still hold it. A
//! secret's value is never written to `outputs`, the failure reason, the audit or a log.
//!
//! `outputs` holds the status code and the duration, never the response body or its headers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use egret_dbt_api::{DbtStepKind, DbtStepType};
use egret_egress::{EgressError, EgressOptions, RequestSpec, Resolver, SsrfPolicy};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::step_exec::{StepAccess, StepCtx, StepExecutor, StepOutput, StepSecrets};

/// A request body is at most this long, secrets included.
pub const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_HEADERS: usize = 32;
const MAX_REDIRECTS: u32 = 5;

pub struct HttpRequestStep {
    pub policy: SsrfPolicy,
    pub resolver: Arc<dyn Resolver>,
    pub secrets: Arc<dyn StepSecrets>,
    /// Asked again at run time, before any secret is read.
    pub access: Arc<dyn StepAccess>,
}

/// Whether a header value or the body of `params` calls `secret()`.
pub(crate) fn uses_secret(params: &Value) -> bool {
    let in_headers = params
        .get("headers")
        .and_then(Value::as_object)
        .is_some_and(|h| {
            h.values()
                .filter_map(Value::as_str)
                .any(|v| !secret_names(v).is_empty())
        });
    let in_body = params
        .get("body")
        .and_then(Value::as_str)
        .is_some_and(|b| !secret_names(b).is_empty());
    in_headers || in_body
}

/// The names `{{ secret('NAME') }}` calls in `text`, in order. Only that exact spelling counts
/// (single or double quotes, spaces optional); anything else with `{{` is left as written.
pub fn secret_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        if let Some(name) = parse_call(&after[..end]) {
            out.push(name.to_string());
        }
        rest = &after[end + 2..];
    }
    out
}

pub(crate) fn parse_call(inner: &str) -> Option<&str> {
    let t = inner.trim().strip_prefix("secret")?.trim_start();
    let t = t.strip_prefix('(')?.strip_suffix(')')?.trim();
    let q = t.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let name = t.strip_prefix(q)?.strip_suffix(q)?;
    (!name.is_empty() && !name.contains(q)).then_some(name)
}

/// `text` with each `secret('NAME')` call replaced by the secret's value. `Err` names the
/// secret that is missing, never a value.
async fn fill(
    text: &str,
    workspace: Uuid,
    secrets: &dyn StepSecrets,
    used: &mut Vec<String>,
) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        match parse_call(&after[..end]) {
            Some(name) => {
                let v = secrets
                    .value(workspace, name)
                    .await
                    .ok_or_else(|| format!("secret '{name}' was not found"))?;
                out.push_str(&v);
                used.push(v);
            }
            None => out.push_str(&rest[start..start + 2 + end + 2]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

pub(crate) fn mask(mut s: String, used: &[String]) -> String {
    // Longest first: a value that holds another is hidden whole, not left as its remainder.
    let mut values: Vec<&String> = used.iter().filter(|v| !v.is_empty()).collect();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for v in values {
        s = s.replace(v.as_str(), "***");
    }
    s
}

/// The `headers` param as a header map, secrets filled in; `used` collects the values to mask.
pub(crate) async fn headers_of(
    params: &Value,
    workspace: Uuid,
    secrets: &dyn StepSecrets,
    used: &mut Vec<String>,
) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    if let Some(h) = params.get("headers") {
        let Some(h) = h.as_object().filter(|h| h.len() <= MAX_HEADERS) else {
            return Err(format!("headers is an object of at most {MAX_HEADERS}"));
        };
        for (k, v) in h {
            let Some(v) = v.as_str() else {
                return Err(format!("header {k} must be text"));
            };
            if egret_egress::is_forbidden_request_header(k) {
                return Err(format!("header {k} cannot be set"));
            }
            let v = fill(v, workspace, secrets, used).await?;
            let (Ok(name), Ok(mut value)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) else {
                return Err(format!("header {k} is not valid"));
            };
            if egret_egress::is_credential_like(k) {
                value.set_sensitive(true);
            }
            headers.insert(name, value);
        }
    }
    Ok(headers)
}

/// `expect`: the statuses that count as success (default: any 2xx).
pub(crate) fn expected(params: &Value) -> Result<Vec<u16>, String> {
    match params.get("expect") {
        None | Some(Value::Null) => Ok((200..300).collect()),
        Some(Value::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|v| {
                v.as_u64()
                    .filter(|c| (100..=599).contains(c))
                    .map(|c| c as u16)
                    .ok_or_else(|| "expect lists status codes from 100 to 599".to_string())
            })
            .collect(),
        _ => Err("expect lists status codes from 100 to 599".into()),
    }
}

fn method_of(params: &Value) -> Result<Method, String> {
    match params.get("method").and_then(Value::as_str) {
        Some(m @ ("GET" | "POST" | "PUT" | "PATCH" | "DELETE")) => {
            Method::from_bytes(m.as_bytes()).map_err(|_| "method is not valid".to_string())
        }
        _ => Err("method is one of GET, POST, PUT, PATCH, DELETE".into()),
    }
}

#[async_trait]
impl StepExecutor for HttpRequestStep {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Http
    }

    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::HttpRequest
    }

    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let method = match method_of(&ctx.params) {
            Ok(m) => m,
            Err(w) => return StepOutput::Failed(w),
        };
        let expect = match expected(&ctx.params) {
            Ok(e) => e,
            Err(w) => return StepOutput::Failed(w),
        };
        let Some(url) = ctx.params.get("url").and_then(Value::as_str) else {
            return StepOutput::Failed("url is required".into());
        };
        if url.contains("{{") {
            return StepOutput::Failed("the url cannot hold a template or a secret".into());
        }
        // The file was checked when it was validated and released, against whoever did that.
        // Whoever holds the right now decides: a grant taken back since then stops the step
        // before a secret is read, whatever the file says.
        if uses_secret(&ctx.params) && !self.access.may_use_secrets(ctx).await {
            return StepOutput::Failed(format!(
                "secret_not_permitted: the release's author or promoter, or the run-as account, \
                 no longer holds {}",
                crate::step_issues::USE_SECRETS
            ));
        }
        let mut used = Vec::new();
        let headers = match headers_of(&ctx.params, ctx.workspace, &*self.secrets, &mut used).await
        {
            Ok(h) => h,
            Err(w) => return StepOutput::Failed(w),
        };
        let body = match ctx.params.get("body") {
            None | Some(Value::Null) => None,
            Some(Value::String(b)) => {
                match fill(b, ctx.workspace, &*self.secrets, &mut used).await {
                    Ok(b) if b.len() <= MAX_BODY_BYTES => Some(Bytes::from(b)),
                    Ok(_) => {
                        return StepOutput::Failed(format!(
                            "body is at most {MAX_BODY_BYTES} bytes"
                        ))
                    }
                    Err(w) => return StepOutput::Failed(w),
                }
            }
            Some(_) => return StepOutput::Failed("body must be text".into()),
        };

        let mut spec = RequestSpec::new(method, url);
        spec.headers = headers;
        spec.body = body;
        let options = EgressOptions {
            connect_timeout: Duration::from_secs(10).min(ctx.timeout),
            timeout: Some(ctx.timeout),
            read_timeout: None,
            max_redirects: MAX_REDIRECTS,
            follow_redirects: true,
            keep_method: false,
        };
        let started = Instant::now();
        let resp = match egret_egress::send(&self.policy, &*self.resolver, &options, spec).await {
            Ok(r) => r,
            Err(EgressError::Timeout) => return StepOutput::TimedOut,
            // The reason is the guard's or the transport's, which name no URL and no header.
            Err(EgressError::Destination { source, .. }) => {
                return StepOutput::Failed(mask(format!("host_not_allowed: {source}"), &used))
            }
            Err(e) => return StepOutput::Failed(mask(e.to_string(), &used)),
        };
        let status = resp.status().as_u16();
        // The body is not read: it is not kept, and dropping the response closes the stream.
        drop(resp);
        let out = json!({"status": status, "duration_ms": started.elapsed().as_millis() as u64});
        if expect.contains(&status) {
            StepOutput::Success(out)
        } else {
            StepOutput::Failed(format!("unexpected status {status}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Secrets(HashMap<String, String>);
    #[async_trait]
    impl StepSecrets for Secrets {
        async fn value(&self, _: Uuid, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
    }

    #[test]
    fn secret_names_finds_only_the_exact_call() {
        assert_eq!(
            secret_names("Bearer {{ secret('tok') }} and {{secret(\"b\")}}"),
            ["tok", "b"]
        );
        assert!(secret_names("{{ vars.x }} {{ secret(tok) }} {{ secret('') }}").is_empty());
        assert!(secret_names("{{ secret('a'").is_empty());
        assert!(secret_names("no templates").is_empty());
    }

    #[tokio::test]
    async fn fill_replaces_the_call_and_names_a_missing_secret_without_a_value() {
        let s = Secrets([("tok".to_string(), "s3cr3t".to_string())].into());
        let mut used = Vec::new();
        let out = fill("Bearer {{ secret('tok') }}!", Uuid::nil(), &s, &mut used)
            .await
            .unwrap();
        assert_eq!(out, "Bearer s3cr3t!");
        assert_eq!(used, ["s3cr3t"]);
        let err = fill("{{ secret('nope') }}", Uuid::nil(), &s, &mut used)
            .await
            .unwrap_err();
        assert_eq!(err, "secret 'nope' was not found");
        // Other templates stay as written, not evaluated.
        let t = fill("{{ vars.x }}", Uuid::nil(), &s, &mut used)
            .await
            .unwrap();
        assert_eq!(t, "{{ vars.x }}");
    }

    #[test]
    fn mask_hides_a_value_wherever_it_appears() {
        assert_eq!(
            mask("bad s3cr3t here s3cr3t".into(), &["s3cr3t".into()]),
            "bad *** here ***"
        );
        assert_eq!(mask("x".into(), &["".into()]), "x");
        // A value that holds another is hidden whole, whatever order the secrets were read in.
        assert_eq!(
            mask("t=abcdef".into(), &["abc".into(), "abcdef".into()]),
            "t=***"
        );
    }

    #[test]
    fn expect_and_method_are_checked() {
        assert_eq!(expected(&json!({})).unwrap().len(), 100);
        assert_eq!(
            expected(&json!({"expect": [200, 404]})).unwrap(),
            [200, 404]
        );
        assert!(expected(&json!({"expect": []})).is_err());
        assert!(expected(&json!({"expect": [99]})).is_err());
        assert!(method_of(&json!({"method": "GET"})).is_ok());
        assert!(method_of(&json!({"method": "TRACE"})).is_err());
        assert!(method_of(&json!({})).is_err());
    }

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A one-shot HTTP server on loopback: answers every request with `status` and records the
    /// raw requests it saw. `silent` accepts and never answers.
    async fn server(status: u16, silent: bool) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else {
                    return;
                };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let mut got = Vec::new();
                    // Read until the headers end and the declared body has arrived.
                    loop {
                        let n = c.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        got.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&got).to_string();
                        if let Some(h) = text.find("\r\n\r\n") {
                            let want = text
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length: ")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if got.len() >= h + 4 + want {
                                break;
                            }
                        }
                    }
                    log.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&got).to_string());
                    if silent {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    let body = "response body that must not be kept";
                    let _ = c
                        .write_all(
                            format!(
                                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        (url, seen)
    }

    struct Fixed;
    #[async_trait]
    impl crate::step_exec::StepSecrets for Fixed {
        async fn value(&self, _: Uuid, name: &str) -> Option<String> {
            (name == "api_token").then(|| "s3cr3t-token".to_string())
        }
    }

    struct Allow(bool);
    #[async_trait]
    impl StepAccess for Allow {
        async fn may_use_secrets(&self, _: &StepCtx) -> bool {
            self.0
        }
    }

    fn step(allow: &[&str]) -> HttpRequestStep {
        HttpRequestStep {
            policy: SsrfPolicy {
                allow_hosts: allow.iter().map(|s| s.to_string()).collect(),
            },
            resolver: Arc::new(egret_egress::SystemResolver),
            secrets: Arc::new(Fixed),
            access: Arc::new(Allow(true)),
        }
    }

    fn ctx(params: Value, timeout: Duration) -> StepCtx {
        StepCtx {
            workspace: Uuid::nil(),
            environment: Uuid::nil(),
            run: Uuid::nil(),
            step_id: "h".into(),
            attempt: 1,
            principal: "svc:x".into(),
            release: None,
            params,
            timeout,
        }
    }

    #[tokio::test]
    async fn a_2xx_is_success_and_keeps_the_status_but_not_the_body() {
        let (url, seen) = server(200, false).await;
        let out = step(&["127.0.0.1"])
            .run(&ctx(
                json!({"method": "POST", "url": url, "body": "{\"a\":1}"}),
                Duration::from_secs(10),
            ))
            .await;
        let StepOutput::Success(v) = out else {
            panic!("{out:?}")
        };
        assert_eq!(v["status"], 200);
        assert!(!v.to_string().contains("response body"), "{v}");
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /hook"), "{req}");
        assert!(req.ends_with("{\"a\":1}"), "{req}");
    }

    #[tokio::test]
    async fn a_principal_without_the_right_never_reaches_a_secret_or_the_network() {
        let (url, seen) = server(200, false).await;
        let mut st = step(&["127.0.0.1"]);
        st.access = Arc::new(Allow(false));
        let with = json!({"method": "GET", "url": url,
                          "headers": {"Authorization": "Bearer {{ secret('api_token') }}"}});
        let out = st.run(&ctx(with, Duration::from_secs(10))).await;
        let StepOutput::Failed(w) = out else {
            panic!("{out:?}")
        };
        assert!(w.starts_with("secret_not_permitted"), "{w}");
        assert!(!w.contains("s3cr3t"), "{w}");
        assert!(seen.lock().unwrap().is_empty());
        // A step with no secret is not asked.
        let out = st
            .run(&ctx(
                json!({"method": "GET", "url": url}),
                Duration::from_secs(10),
            ))
            .await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
    }

    #[tokio::test]
    async fn a_status_outside_expect_fails_and_expect_widens_the_success_set() {
        let (url, _) = server(404, false).await;
        let p = |expect: Value| json!({"method": "GET", "url": url, "expect": expect});
        let out = step(&["127.0.0.1"])
            .run(&ctx(p(json!([200])), Duration::from_secs(10)))
            .await;
        assert_eq!(out, StepOutput::Failed("unexpected status 404".into()));
        let out = step(&["127.0.0.1"])
            .run(&ctx(p(json!([404])), Duration::from_secs(10)))
            .await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
    }

    #[tokio::test]
    async fn a_secret_reaches_the_request_and_nothing_else() {
        let (url, seen) = server(500, false).await;
        let out = step(&["127.0.0.1"])
            .run(&ctx(
                json!({"method": "GET", "url": url,
                       "headers": {"Authorization": "Bearer {{ secret('api_token') }}"}}),
                Duration::from_secs(10),
            ))
            .await;
        // The request carried the value; the failure reason does not.
        assert!(seen.lock().unwrap()[0].contains("Bearer s3cr3t-token"));
        let StepOutput::Failed(why) = out else {
            panic!("{out:?}")
        };
        assert!(!why.contains("s3cr3t"), "{why}");
        // A missing secret names the secret, not a value, and sends nothing.
        let before = seen.lock().unwrap().len();
        let out = step(&["127.0.0.1"])
            .run(&ctx(
                json!({"method": "GET", "url": url,
                       "headers": {"X": "{{ secret('nope') }}"}}),
                Duration::from_secs(10),
            ))
            .await;
        assert_eq!(
            out,
            StepOutput::Failed("secret 'nope' was not found".into())
        );
        assert_eq!(seen.lock().unwrap().len(), before);
    }

    #[tokio::test]
    async fn the_egress_guard_refuses_a_loopback_host_unless_the_operator_allows_it() {
        let (url, seen) = server(200, false).await;
        let out = step(&[])
            .run(&ctx(
                json!({"method": "GET", "url": url}),
                Duration::from_secs(10),
            ))
            .await;
        let StepOutput::Failed(why) = out else {
            panic!("{out:?}")
        };
        assert!(why.starts_with("host_not_allowed"), "{why}");
        assert!(seen.lock().unwrap().is_empty(), "nothing was sent");
    }

    #[tokio::test]
    async fn a_url_with_a_template_or_a_forbidden_header_is_refused_before_any_request() {
        let (url, seen) = server(200, false).await;
        let s = step(&["127.0.0.1"]);
        let t = Duration::from_secs(10);
        let out = s
            .run(&ctx(
                json!({"method": "GET", "url": format!("{url}?k={{{{ secret('api_token') }}}}")}),
                t,
            ))
            .await;
        assert!(matches!(out, StepOutput::Failed(_)), "{out:?}");
        let out = s
            .run(&ctx(
                json!({"method": "GET", "url": url, "headers": {"Host": "evil"}}),
                t,
            ))
            .await;
        assert!(matches!(out, StepOutput::Failed(_)), "{out:?}");
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_server_that_never_answers_times_the_step_out() {
        let (url, _) = server(200, true).await;
        let out = step(&["127.0.0.1"])
            .run(&ctx(
                json!({"method": "GET", "url": url}),
                Duration::from_millis(300),
            ))
            .await;
        assert_eq!(out, StepOutput::TimedOut);
    }

    /// A server that answers every request with a 302 to itself, and counts them.
    async fn looping_server() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = count.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else {
                    return;
                };
                let n = n.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8 * 1024];
                    let _ = c.read(&mut buf).await;
                    n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = c
                        .write_all(
                            b"HTTP/1.1 302 X\r\nlocation: /hook\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        (url, count)
    }

    /// R1.5 S4: the step stops following redirects after `MAX_REDIRECTS` hops and fails.
    #[tokio::test]
    async fn a_redirect_loop_stops_at_the_steps_limit() {
        let (url, count) = looping_server().await;
        let out = step(&["127.0.0.1"])
            .run(&ctx(
                json!({"method": "GET", "url": url}),
                Duration::from_secs(10),
            ))
            .await;
        let StepOutput::Failed(why) = out else {
            panic!("{out:?}")
        };
        assert!(why.contains("redirect"), "{why}");
        assert_eq!(
            count.load(std::sync::atomic::Ordering::SeqCst),
            MAX_REDIRECTS as usize + 1,
            "the first request plus the followed hops"
        );
    }
}
