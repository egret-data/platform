//! R1.5 PR 4: the sensors `wait.sql` and `wait.http`.
//!
//! A sensor asks the same question every `interval_s` seconds until the answer is yes, the
//! step's `timeout_s` passes (`timed_out`) or the run is cancelled (the future is dropped, so
//! the wait ends at once, even in the middle of a probe). v1 holds a worker for the whole
//! wait; `interval_s` is at least 30.
//!
//! Each probe is the executor of the plain step: `wait.sql` sends its one statement the way
//! `sql.query` does (same connection, same run-as principal, no templating), `wait.http` sends
//! a GET through the same egress guard as `http.request`. A probe that fails for a reason that
//! may pass (the engine restarts, the host is down) is tried again; three in a row end the
//! step with the last reason. A refused host or a missing connection ends it at once.
//!
//! `outputs` holds only the number of probes and the seconds waited: no rows, no SQL, no body.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use egret_dbt_api::{
    issue_codes as code, DbtPipelineIssue, DbtPipelineStepDto, DbtStepKind, DbtStepType,
};
use egret_egress::{EgressError, EgressOptions, RequestSpec, Resolver, SsrfPolicy};
use egret_metastore::Db;
use reqwest::Method;
use serde_json::{json, Value};

use crate::pipeline_spec::step_issue;
use crate::step_exec::{StepCtx, StepExecutor, StepOutput, StepSecrets};
use crate::wap_adopt::{WapSql, WapTarget};

/// The least time between two probes.
pub const MIN_INTERVAL_S: u64 = 30;
const MAX_INTERVAL_S: u64 = 86_400;
const TRIES: u32 = 3;
/// One probe never takes longer than this.
const PROBE_LIMIT: Duration = Duration::from_secs(60);
const MAX_BODY: usize = 256 * 1024;
const MAX_PATH: usize = 200;

/// What one probe found.
#[derive(Debug, PartialEq)]
pub enum Probe {
    Done,
    NotYet,
    /// Failed for a reason that may pass.
    Retry(String),
    /// Failed for a reason that will not pass.
    Fatal(String),
}

/// Probes every `interval` until done, the budget `timeout` is spent, or the future is dropped.
pub async fn poll<F, Fut>(timeout: Duration, interval: Duration, mut probe: F) -> StepOutput
where
    F: FnMut(Duration) -> Fut,
    Fut: Future<Output = Probe>,
{
    let started = Instant::now();
    let mut polls = 0u64;
    let mut failures = 0u32;
    loop {
        let left = timeout.saturating_sub(started.elapsed());
        if left.is_zero() {
            return StepOutput::TimedOut;
        }
        polls += 1;
        match probe(left).await {
            Probe::Done => {
                return StepOutput::Success(
                    json!({"polls": polls, "waited_s": started.elapsed().as_secs()}),
                )
            }
            Probe::Fatal(why) => return StepOutput::Failed(why),
            Probe::Retry(why) => {
                failures += 1;
                if failures >= TRIES {
                    return StepOutput::Failed(why);
                }
            }
            Probe::NotYet => failures = 0,
        }
        let left = timeout.saturating_sub(started.elapsed());
        tokio::time::sleep(interval.min(left)).await;
    }
}

fn interval_of(params: &Value) -> Result<Duration, String> {
    params
        .get("interval_s")
        .and_then(Value::as_u64)
        .filter(|s| (MIN_INTERVAL_S..=MAX_INTERVAL_S).contains(s))
        .map(Duration::from_secs)
        .ok_or_else(|| format!("interval_s is {MIN_INTERVAL_S} to {MAX_INTERVAL_S}"))
}

/// `interval_s` of a sensor, and that it fits in `timeout_s`.
pub fn check_interval(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    let mut bad = |why: String| {
        errors.push(step_issue(
            i,
            s,
            "params.interval_s",
            code::PARAM_INVALID,
            why,
        ))
    };
    match interval_of(&s.params) {
        Err(why) => bad(why),
        Ok(iv) => {
            if s.params
                .get("timeout_s")
                .and_then(Value::as_u64)
                .is_some_and(|t| iv.as_secs() > t)
            {
                bad("interval_s is longer than timeout_s".into());
            }
        }
    }
}

/// Whether a cell counts as yes: not null, false, 0, an empty text, `"0"` or `"false"`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !matches!(s.trim().to_lowercase().as_str(), "" | "0" | "false"),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

// ── wait.sql ────────────────────────────────────────────────────────────────

pub struct WaitSqlStep {
    pub db: Db,
    pub sql: Arc<dyn WapSql>,
}

#[async_trait]
impl StepExecutor for WaitSqlStep {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Wait
    }
    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::WaitSql
    }

    /// Done when the statement returns a row whose first cell is truthy.
    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let p = |k: &str| ctx.params.get(k).and_then(Value::as_str);
        let (Some(conn), Some(catalog), Some(text)) = (p("connection"), p("catalog"), p("sql"))
        else {
            return StepOutput::Failed("the step has no connection, catalog or sql".into());
        };
        let interval = match interval_of(&ctx.params) {
            Ok(i) => i,
            Err(w) => return StepOutput::Failed(w),
        };
        let stmt = match crate::pipeline_sql::one_statement(catalog, text) {
            Ok(s) => s,
            Err(w) => return StepOutput::Failed(w.into()),
        };
        let Some(database) =
            crate::pipeline_sql::connection_id(&self.db, ctx.workspace, conn).await
        else {
            return StepOutput::Failed("the connection no longer exists".into());
        };
        let target = WapTarget {
            workspace: ctx.workspace,
            database,
            catalog: catalog.to_string(),
            run_as: ctx.principal.clone(),
        };
        let target = &target;
        poll(ctx.timeout, interval, |left| async move {
            // The connection is looked up again on each probe: one dropped meanwhile ends the wait.
            if crate::pipeline_sql::connection_id(&self.db, ctx.workspace, conn)
                .await
                .is_none()
            {
                return Probe::Fatal("the connection no longer exists".into());
            }
            let limit = left.min(PROBE_LIMIT);
            match tokio::time::timeout(limit, self.sql.query(target, stmt, 1)).await {
                Err(_) => Probe::Retry("the engine did not answer in time".into()),
                Ok(Err(e)) => Probe::Retry(one_line(&e)),
                Ok(Ok(r)) => match r.rows.first().and_then(|row| row.first()) {
                    Some(c) if truthy(c) => Probe::Done,
                    _ => Probe::NotYet,
                },
            }
        })
        .await
    }
}

fn one_line(e: &str) -> String {
    e.lines()
        .next()
        .unwrap_or("failed")
        .chars()
        .take(300)
        .collect()
}

// ── wait.http ───────────────────────────────────────────────────────────────

pub struct WaitHttpStep {
    pub policy: SsrfPolicy,
    pub resolver: Arc<dyn Resolver>,
    pub secrets: Arc<dyn StepSecrets>,
}

/// The value at `path` (`a.b[0].c`, a leading `$.` allowed), if the JSON has one.
pub fn json_at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let path = path
        .strip_prefix("$.")
        .unwrap_or(path.strip_prefix('$').unwrap_or(path));
    let mut cur = v;
    for seg in path.split('.') {
        let (name, mut rest) = match seg.find('[') {
            Some(i) => (&seg[..i], &seg[i..]),
            None => (seg, ""),
        };
        if !name.is_empty() {
            cur = cur.get(name)?;
        } else if rest.is_empty() {
            return None;
        }
        while let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']')?;
            cur = cur.get(r[..end].parse::<usize>().ok()?)?;
            rest = &r[end + 1..];
        }
        if !rest.is_empty() {
            return None;
        }
    }
    Some(cur)
}

/// Whether `path` is spelled in a way [`json_at`] reads.
pub fn path_ok(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_PATH {
        return false;
    }
    let p = path
        .strip_prefix("$.")
        .unwrap_or(path.strip_prefix('$').unwrap_or(path));
    !p.is_empty()
        && p.split('.').all(|seg| {
            let name = seg.split('[').next().unwrap_or("");
            let idx = &seg[name.len()..];
            (!name.is_empty() || !idx.is_empty())
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && idx.split('[').skip(1).all(|i| {
                    i.strip_suffix(']')
                        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                })
                && (idx.is_empty() || idx.starts_with('['))
        })
}

/// What `body` says about the condition: `json_path` must exist and equal `json_equals`, or be
/// truthy when there is no `json_equals`.
pub fn body_matches(params: &Value, body: &[u8]) -> bool {
    let Some(path) = params.get("json_path").and_then(Value::as_str) else {
        return true;
    };
    let Ok(doc) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    match (json_at(&doc, path), params.get("json_equals")) {
        (Some(v), Some(want)) if !want.is_null() => v == want,
        (Some(v), _) => truthy(v),
        (None, _) => false,
    }
}

/// The pure checks of a `wait.http` step's params.
pub fn check_http_params(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    let mut bad = |path: &str, why: &str| {
        errors.push(step_issue(
            i,
            s,
            &format!("params.{path}"),
            code::PARAM_INVALID,
            why.to_string(),
        ))
    };
    match s.params.get("url").and_then(Value::as_str) {
        None => bad("url", "url is required"),
        Some(u) if u.contains("{{") => bad("url", "the url cannot hold a template or a secret"),
        Some(u) if !(u.starts_with("http://") || u.starts_with("https://")) => {
            bad("url", "the url must be http or https")
        }
        Some(_) => {}
    }
    if let Err(w) = crate::step_http::expected(&s.params) {
        bad("expect", &w);
    }
    match s.params.get("json_path") {
        None | Some(Value::Null) => {
            if s.params.get("json_equals").is_some_and(|v| !v.is_null()) {
                bad("json_equals", "json_equals needs json_path");
            }
        }
        Some(Value::String(p)) if path_ok(p) => {}
        Some(_) => bad(
            "json_path",
            "json_path is names and [n] indexes joined by dots, such as data.items[0].state",
        ),
    }
    if s.params
        .get("json_equals")
        .is_some_and(|v| v.is_array() || v.is_object())
    {
        bad(
            "json_equals",
            "json_equals is a text, a number or true/false",
        );
    }
}

#[async_trait]
impl StepExecutor for WaitHttpStep {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Wait
    }
    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::WaitHttp
    }

    /// Done when a GET answers with one of `expect` (default any 2xx) and, with `json_path`,
    /// the body holds the wanted value there.
    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let interval = match interval_of(&ctx.params) {
            Ok(i) => i,
            Err(w) => return StepOutput::Failed(w),
        };
        let expect = match crate::step_http::expected(&ctx.params) {
            Ok(e) => e,
            Err(w) => return StepOutput::Failed(w),
        };
        let Some(url) = ctx.params.get("url").and_then(Value::as_str) else {
            return StepOutput::Failed("url is required".into());
        };
        if url.contains("{{") {
            return StepOutput::Failed("the url cannot hold a template or a secret".into());
        }
        let wants_body = ctx.params.get("json_path").is_some_and(|p| !p.is_null());
        let expect = &expect;
        poll(ctx.timeout, interval, |left| async move {
            // Headers are built on each probe: a secret rotated meanwhile is read again.
            let mut used = Vec::new();
            let headers = match crate::step_http::headers_of(
                &ctx.params,
                ctx.workspace,
                &*self.secrets,
                &mut used,
            )
            .await
            {
                Ok(h) => h,
                Err(w) => return Probe::Fatal(w),
            };
            let mut spec = RequestSpec::new(Method::GET, url);
            spec.headers = headers;
            let limit = left.min(PROBE_LIMIT);
            let options = EgressOptions {
                connect_timeout: Duration::from_secs(10).min(limit),
                timeout: Some(limit),
                read_timeout: None,
                max_redirects: 5,
                follow_redirects: true,
            };
            let mut resp =
                match egret_egress::send(&self.policy, &*self.resolver, &options, spec).await {
                    Ok(r) => r,
                    Err(EgressError::Destination { source, .. }) => {
                        return Probe::Fatal(crate::step_http::mask(
                            format!("host_not_allowed: {source}"),
                            &used,
                        ))
                    }
                    Err(e) => return Probe::Retry(crate::step_http::mask(e.to_string(), &used)),
                };
            if !expect.contains(&resp.status().as_u16()) {
                return Probe::NotYet;
            }
            if !wants_body {
                return Probe::Done;
            }
            let mut body = Vec::new();
            loop {
                match resp.chunk().await {
                    Ok(Some(c)) => {
                        body.extend_from_slice(&c);
                        if body.len() > MAX_BODY {
                            return Probe::Fatal("the response is larger than 256 KiB".into());
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return Probe::Retry("the response could not be read".into()),
                }
            }
            if body_matches(&ctx.params, &body) {
                Probe::Done
            } else {
                Probe::NotYet
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const MS: Duration = Duration::from_millis(5);

    #[tokio::test]
    async fn poll_ends_when_the_probe_says_done_and_counts_the_probes() {
        let n = AtomicU32::new(0);
        let out = poll(Duration::from_secs(5), MS, |_| async {
            if n.fetch_add(1, Ordering::SeqCst) < 2 {
                Probe::NotYet
            } else {
                Probe::Done
            }
        })
        .await;
        let StepOutput::Success(v) = out else {
            panic!("{out:?}")
        };
        assert_eq!(v["polls"], 3);
    }

    #[tokio::test]
    async fn poll_times_out_and_retries_only_three_failures_in_a_row() {
        assert_eq!(
            poll(Duration::from_millis(40), MS, |_| async { Probe::NotYet }).await,
            StepOutput::TimedOut
        );
        let n = AtomicU32::new(0);
        let out = poll(Duration::from_secs(5), MS, |_| async {
            n.fetch_add(1, Ordering::SeqCst);
            Probe::Retry("down".into())
        })
        .await;
        assert_eq!(out, StepOutput::Failed("down".into()));
        assert_eq!(n.load(Ordering::SeqCst), 3);
        // A probe that answers in between starts the count again.
        let n = AtomicU32::new(0);
        let out = poll(Duration::from_secs(5), MS, |_| async {
            match n.fetch_add(1, Ordering::SeqCst) {
                0 | 1 | 3 | 4 => Probe::Retry("down".into()),
                2 => Probe::NotYet,
                _ => Probe::Done,
            }
        })
        .await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
        assert_eq!(
            poll(Duration::from_secs(5), MS, |_| async {
                Probe::Fatal("no".into())
            })
            .await,
            StepOutput::Failed("no".into())
        );
    }

    #[tokio::test]
    async fn dropping_a_poll_stops_it_in_the_middle_of_a_probe() {
        let n = Arc::new(AtomicU32::new(0));
        let seen = n.clone();
        let wait = poll(
            Duration::from_secs(60),
            Duration::from_secs(60),
            move |_| {
                let seen = seen.clone();
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    Probe::Done
                }
            },
        );
        assert!(tokio::time::timeout(Duration::from_millis(50), wait)
            .await
            .is_err());
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn truthy_reads_a_cell_the_way_a_person_would() {
        for (v, want) in [
            (json!(null), false),
            (json!(false), false),
            (json!(0), false),
            (json!("0"), false),
            (json!(" False "), false),
            (json!(""), false),
            (json!(1), true),
            (json!("ready"), true),
            (json!(true), true),
            (json!(0.5), true),
        ] {
            assert_eq!(truthy(&v), want, "{v}");
        }
    }

    #[test]
    fn json_paths_are_read_and_checked() {
        let d = json!({"data": {"items": [{"state": "ready"}, {"state": "x"}]}, "ok": true});
        assert_eq!(json_at(&d, "data.items[0].state"), Some(&json!("ready")));
        assert_eq!(json_at(&d, "$.data.items[1].state"), Some(&json!("x")));
        assert_eq!(json_at(&d, "data.items[2]"), None);
        assert_eq!(json_at(&d, "data.nope"), None);
        for good in ["a", "a.b", "a[0]", "a[0][1].c", "$.a-b_c", "[0]"] {
            assert!(path_ok(good), "{good}");
        }
        for bad in ["", "a..b", "a[", "a[]", "a[x]", "a b", "$", "a.", "a]0["] {
            assert!(!path_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_body_matches_by_value_or_by_truth() {
        let want = |p: Value| body_matches(&p, br#"{"job": {"state": "done", "n": 0}}"#);
        assert!(want(json!({})));
        assert!(want(json!({"json_path": "job.state"})));
        assert!(want(
            json!({"json_path": "job.state", "json_equals": "done"})
        ));
        assert!(!want(
            json!({"json_path": "job.state", "json_equals": "failed"})
        ));
        assert!(!want(json!({"json_path": "job.n"})));
        assert!(want(json!({"json_path": "job.n", "json_equals": 0})));
        assert!(!want(json!({"json_path": "job.missing"})));
        assert!(!body_matches(&json!({"json_path": "a"}), b"not json"));
    }

    #[test]
    fn interval_is_at_least_30_and_within_the_timeout() {
        for (iv, ok) in [(json!(29), false), (json!(30), true), (json!("30"), false)] {
            assert_eq!(interval_of(&json!({"interval_s": iv})).is_ok(), ok);
        }
        assert!(interval_of(&json!({})).is_err());
    }

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A loopback server that answers every request with `status` and `body`.
    async fn server(status: u16, body: &'static str) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/ready", l.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let _ = c.read(&mut buf).await;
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
        url
    }

    struct NoSecrets;
    #[async_trait]
    impl StepSecrets for NoSecrets {
        async fn value(&self, _: uuid::Uuid, _: &str) -> Option<String> {
            None
        }
    }

    fn http_step(allow: &[&str]) -> WaitHttpStep {
        WaitHttpStep {
            policy: SsrfPolicy {
                allow_hosts: allow.iter().map(|s| s.to_string()).collect(),
            },
            resolver: Arc::new(egret_egress::SystemResolver),
            secrets: Arc::new(NoSecrets),
        }
    }

    fn ctx(params: Value, timeout: Duration) -> StepCtx {
        StepCtx {
            workspace: uuid::Uuid::nil(),
            environment: uuid::Uuid::nil(),
            run: uuid::Uuid::nil(),
            step_id: "w".into(),
            attempt: 1,
            principal: "svc:x".into(),
            release: None,
            params,
            timeout,
        }
    }

    #[tokio::test]
    async fn wait_http_is_done_on_the_first_matching_answer_and_keeps_no_body() {
        let url = server(200, r#"{"job": {"state": "done"}}"#).await;
        let p =
            json!({"url": url, "interval_s": 30, "json_path": "job.state", "json_equals": "done"});
        let out = http_step(&["127.0.0.1"])
            .run(&ctx(p, Duration::from_secs(10)))
            .await;
        let StepOutput::Success(v) = out else {
            panic!("{out:?}")
        };
        assert_eq!(v["polls"], 1);
        assert!(!v.to_string().contains("done"), "{v}");
    }

    #[tokio::test]
    async fn wait_http_keeps_waiting_while_the_answer_is_not_yet_the_wanted_one() {
        // A wrong value and a wrong status are "not yet": the step runs into its timeout.
        let url = server(200, r#"{"job": {"state": "running"}}"#).await;
        let p =
            json!({"url": url, "interval_s": 30, "json_path": "job.state", "json_equals": "done"});
        let out = http_step(&["127.0.0.1"])
            .run(&ctx(p, Duration::from_millis(300)))
            .await;
        assert_eq!(out, StepOutput::TimedOut);
        let url = server(503, "").await;
        let out = http_step(&["127.0.0.1"])
            .run(&ctx(
                json!({"url": url, "interval_s": 30}),
                Duration::from_millis(300),
            ))
            .await;
        assert_eq!(out, StepOutput::TimedOut);
        let url = server(404, "").await;
        let out = http_step(&["127.0.0.1"])
            .run(&ctx(
                json!({"url": url, "interval_s": 30, "expect": [404]}),
                Duration::from_secs(10),
            ))
            .await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
    }

    #[tokio::test]
    async fn wait_http_refuses_a_host_the_guard_refuses_at_once() {
        let url = server(200, "").await;
        let out = http_step(&[])
            .run(&ctx(
                json!({"url": url, "interval_s": 30}),
                Duration::from_secs(10),
            ))
            .await;
        let StepOutput::Failed(why) = out else {
            panic!("{out:?}")
        };
        assert!(why.starts_with("host_not_allowed"), "{why}");
    }
}
