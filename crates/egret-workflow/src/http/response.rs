//! The response side: Kestra's status rule (`HttpClient.isAllowedStatusCode`),
//! its failure message (`HttpResponseFailure`), the capped body read, the
//! `headers` output, and transport errors as task-run messages.
//!
//! **The status rule is Kestra's, not "2xx".** `allowedResponseCodes`, when
//! set and non-empty, is the whole rule (2xx included only if listed); else
//! `allowFailed` passes everything; else a code below 400 passes -- so a 3xx
//! returned with `followRedirects: false` succeeds, as in Kestra.
//!
//! **The failure message carries at most [`FAILURE_BODY_BYTES`] of the body,
//! masked** (spec D6; Kestra puts the whole body in it, and that message is
//! the task run's message and a log line).

use bytes::{Bytes, BytesMut};
use egret_egress::{DestinationError, EgressError};
use reqwest::header::HeaderMap;
use serde_json::{Map, Value};

use super::mask::MaskSet;
use super::spec::ResolvedOptions;

/// The most response-body bytes a failure message quotes.
pub const FAILURE_BODY_BYTES: usize = 4096;

/// `HttpClient.isAllowedStatusCode`.
pub fn check_status(code: u16, opts: &ResolvedOptions) -> bool {
    if let Some(codes) = &opts.allowed_response_codes {
        return codes.contains(&code);
    }
    opts.allow_failed || code < 400
}

/// Kestra's `"Failed http request with response code '<code>'"`, plus
/// `" and body:\n<body>"` when there is one: here at most
/// [`FAILURE_BODY_BYTES`] of it, masked, with a note when it was cut.
/// `body_cut`: the caller stopped reading before the body's end.
pub fn failure_message(code: u16, body: &[u8], body_cut: bool, masks: &MaskSet) -> String {
    let mut msg = format!("Failed http request with response code '{code}'");
    if !body.is_empty() {
        let (text, cut) = masks.truncate_masked(body, FAILURE_BODY_BYTES);
        msg.push_str(" and body:\n");
        msg.push_str(&text);
        if cut || body_cut {
            msg.push_str(&format!(
                "\n[body truncated to its first {FAILURE_BODY_BYTES} bytes]"
            ));
        }
    }
    msg
}

/// `Ok(res)` when [`check_status`] passes; otherwise reads the head of the
/// body and returns [`failure_message`].
pub async fn ensure_allowed(
    res: reqwest::Response,
    opts: &ResolvedOptions,
    masks: &MaskSet,
) -> Result<reqwest::Response, String> {
    let code = res.status().as_u16();
    if check_status(code, opts) {
        return Ok(res);
    }
    // Enough past the limit that a value straddling it is read whole.
    let want = FAILURE_BODY_BYTES + masks.longest() + 1;
    let (body, cut) = read_prefix(res, want).await;
    Err(failure_message(code, &body, cut, masks))
}

/// At most `n` bytes of the body, best effort (a read error ends it). `true`
/// when the body went on past `n`.
pub async fn read_prefix(mut res: reqwest::Response, n: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    while out.len() <= n {
        match res.chunk().await {
            Ok(Some(c)) => out.extend_from_slice(&c),
            _ => break,
        }
    }
    let cut = out.len() > n;
    out.truncate(n);
    (out, cut)
}

/// The body was over the cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyTooLarge {
    pub max: u64,
    /// `Content-Length`, when the server sent one.
    pub length: Option<u64>,
}

impl std::fmt::Display for BodyTooLarge {
    /// `Request.java:377-382`, adapted: egret stops reading at the cap, so the
    /// size is `Content-Length` or "more than" the cap.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = match self.length {
            Some(l) => format!("{l} bytes"),
            None => format!("more than {} bytes", self.max),
        };
        write!(
            f,
            "Response body is too large to store in task outputs ({n} > max {} bytes). Use \
             io.kestra.plugin.core.http.Download to fetch large payloads as files instead.",
            self.max
        )
    }
}

/// What reading a body can fail with.
#[derive(Debug)]
pub enum ReadError {
    TooLarge(BodyTooLarge),
    /// The connection failed or timed out mid-body (no URL in the text).
    Transport(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::TooLarge(t) => t.fmt(f),
            ReadError::Transport(t) => f.write_str(t),
        }
    }
}

/// The whole body, failing as soon as it passes `max` bytes (never buffering
/// more than `max` plus one chunk). A `Content-Length` over `max` fails before
/// any read.
pub async fn read_capped(mut res: reqwest::Response, max: u64) -> Result<Bytes, ReadError> {
    let length = res.content_length();
    if length.is_some_and(|l| l > max) {
        return Err(ReadError::TooLarge(BodyTooLarge { max, length }));
    }
    let mut out = BytesMut::new();
    loop {
        match res.chunk().await {
            Ok(Some(c)) => {
                if (out.len() + c.len()) as u64 > max {
                    return Err(ReadError::TooLarge(BodyTooLarge { max, length }));
                }
                out.extend_from_slice(&c);
            }
            Ok(None) => return Ok(out.freeze()),
            Err(e) if e.is_timeout() => {
                return Err(ReadError::Transport("request timed out".into()))
            }
            Err(e) => return Err(ReadError::Transport(e.without_url().to_string())),
        }
    }
}

/// The `headers` output: `Map<String, List<String>>`, as Kestra's
/// `HttpHeaders.map()`. Names are lower-case (HTTP/2 and hyper normalise them).
pub fn headers_output(headers: &HeaderMap) -> Value {
    let mut out = Map::new();
    for name in headers.keys() {
        let values: Vec<Value> = headers
            .get_all(name)
            .iter()
            .map(|v| Value::String(String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        out.insert(name.as_str().to_string(), Value::Array(values));
    }
    Value::Object(out)
}

/// An egress failure as a task-run message, masked. A refused destination
/// says how an operator opens a private host.
pub fn transport_message(err: &EgressError, masks: &MaskSet) -> String {
    let text = match err {
        EgressError::Destination {
            source: DestinationError::Blocked(..),
            ..
        } => format!(
            "{err}. egret refuses private, loopback, link-local and metadata addresses; an \
             operator can allow a host with workflow.http.allow_hosts"
        ),
        other => other.to_string(),
    };
    masks.mask(&text)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use reqwest::header::{HeaderName, HeaderValue};

    use super::*;
    use crate::logs::MASK;

    fn opts(allow_failed: bool, codes: Option<Vec<u16>>) -> ResolvedOptions {
        ResolvedOptions {
            follow_redirects: true,
            allow_failed,
            allowed_response_codes: codes,
            connect_timeout: None,
            read_idle_timeout: Duration::from_secs(60),
            logs: Vec::new(),
        }
    }

    const NOTE: &str = "\n[body truncated to its first 4096 bytes]";

    #[test]
    fn an_allowed_codes_list_is_the_whole_status_rule() {
        let o = opts(false, Some(vec![201, 404]));
        assert!(check_status(201, &o));
        assert!(check_status(404, &o), "a listed 4xx passes");
        assert!(!check_status(200, &o), "an unlisted 2xx fails");
        assert!(!check_status(500, &o));
        // The list wins over `allowFailed` too.
        let o = opts(true, Some(vec![201]));
        assert!(!check_status(200, &o));
        assert!(!check_status(500, &o));
    }

    #[test]
    fn allow_failed_passes_every_code_without_a_list() {
        let o = opts(true, None);
        for code in [200, 302, 400, 404, 500, 599] {
            assert!(check_status(code, &o), "{code}");
        }
    }

    #[test]
    fn by_default_codes_below_400_pass_and_400_up_fail() {
        let o = opts(false, None);
        for code in [100, 200, 204, 301, 304, 399] {
            assert!(check_status(code, &o), "{code} passes");
        }
        for code in [400, 401, 404, 500, 503] {
            assert!(!check_status(code, &o), "{code} fails");
        }
    }

    #[test]
    fn no_body_gives_only_the_status_sentence() {
        let m = failure_message(503, b"", false, &MaskSet::default());
        assert_eq!(m, "Failed http request with response code '503'");
        // `body_cut` alone, with nothing read, adds nothing.
        let m = failure_message(503, b"", true, &MaskSet::default());
        assert_eq!(m, "Failed http request with response code '503'");
    }

    #[test]
    fn a_body_is_appended_after_and_body() {
        let m = failure_message(404, b"not here", false, &MaskSet::default());
        assert_eq!(
            m,
            "Failed http request with response code '404' and body:\nnot here"
        );
    }

    #[test]
    fn a_body_over_the_limit_is_cut_with_a_note() {
        let body = vec![b'a'; FAILURE_BODY_BYTES + 10];
        let m = failure_message(500, &body, false, &MaskSet::default());
        let head = "Failed http request with response code '500' and body:\n";
        assert!(m.starts_with(head));
        assert!(m.ends_with(NOTE), "{m:?}");
        assert_eq!(m.len(), head.len() + FAILURE_BODY_BYTES + NOTE.len());
    }

    #[test]
    fn a_truncated_read_adds_the_note_to_a_short_body() {
        let m = failure_message(500, b"head", true, &MaskSet::default());
        assert_eq!(
            m,
            format!("Failed http request with response code '500' and body:\nhead{NOTE}")
        );
    }

    #[test]
    fn the_body_is_masked() {
        let masks = MaskSet::new(["s3cr3t"]);
        let m = failure_message(401, b"token s3cr3t refused", false, &masks);
        assert_eq!(
            m,
            format!("Failed http request with response code '401' and body:\ntoken {MASK} refused")
        );
        assert!(!m.contains("s3cr3t"));
    }

    #[test]
    fn headers_output_keys_are_lower_case_and_repeats_keep_order() {
        let mut h = HeaderMap::new();
        h.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("text/plain"),
        );
        let cookie = HeaderName::from_bytes(b"Set-Cookie").unwrap();
        h.append(cookie.clone(), HeaderValue::from_static("b=2"));
        h.append(cookie.clone(), HeaderValue::from_static("a=1; Path=/"));
        h.append(cookie, HeaderValue::from_static("c=3"));
        assert_eq!(
            headers_output(&h),
            serde_json::json!({
                "content-type": ["text/plain"],
                "set-cookie": ["b=2", "a=1; Path=/", "c=3"],
            })
        );
    }

    #[test]
    fn headers_output_of_no_headers_is_an_empty_object() {
        assert_eq!(headers_output(&HeaderMap::new()), serde_json::json!({}));
    }

    #[test]
    fn body_too_large_names_the_content_length_when_known() {
        let e = BodyTooLarge {
            max: 1024,
            length: Some(5000),
        };
        assert_eq!(
            e.to_string(),
            "Response body is too large to store in task outputs (5000 bytes > max 1024 bytes). \
             Use io.kestra.plugin.core.http.Download to fetch large payloads as files instead."
        );
    }

    #[test]
    fn body_too_large_says_more_than_the_cap_without_a_length() {
        let e = BodyTooLarge {
            max: 1024,
            length: None,
        };
        assert_eq!(
            e.to_string(),
            "Response body is too large to store in task outputs (more than 1024 bytes > max \
             1024 bytes). Use io.kestra.plugin.core.http.Download to fetch large payloads as \
             files instead."
        );
    }
}
