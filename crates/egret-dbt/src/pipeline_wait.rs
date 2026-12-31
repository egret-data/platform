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
use std::time::Duration;

use async_trait::async_trait;
use egret_dbt_api::{
    issue_codes as code, DbtPipelineIssue, DbtPipelineStepDto, DbtStepKind, DbtStepType,
};
use egret_egress::{EgressError, EgressOptions, RequestSpec, Resolver, SsrfPolicy};
use egret_metastore::Db;
use reqwest::Method;
use serde_json::{json, Value};
use tokio::time::Instant;
use uuid::Uuid;

use crate::pipeline_spec::step_issue;
use crate::step_exec::{StepAccess, StepCtx, StepExecutor, StepOutput, StepSecrets};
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
            return StepOutput::TimedOutWith {
                polls,
                waited_s: started.elapsed().as_secs(),
            };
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
        let (stmt, binds) = match crate::pipeline_sql::bound_statement(catalog, text, &ctx.params) {
            Ok(s) => s,
            Err(w) => return StepOutput::Failed(w),
        };
        let binds = &binds;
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
            // Every poll sends the same statement and the same values.
            let ask = async {
                if binds.is_empty() {
                    self.sql.query(target, stmt, 1).await
                } else {
                    self.sql.query_bound(target, stmt, binds, 1).await
                }
            };
            match tokio::time::timeout(limit, ask).await {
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
                keep_method: false,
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

// ── wait.object ─────────────────────────────────────────────────────────────

/// What one probe of a storage location asks. `key` is already rendered; the probe checks it
/// again (and everything else) before any store is opened.
pub struct ProbeRequest<'a> {
    pub workspace: Uuid,
    /// The `name` of a storage connection.
    pub location: &'a str,
    /// An object key, or a prefix when it ends with `/`.
    pub key: &'a str,
    pub min_size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeAnswer {
    Found,
    NotYet,
}

/// Why a probe did not answer. Codes only: whatever the store said stays out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    LocationUnknown,
    NotPermitted,
    KeyInvalid,
    /// The store could not be reached or did not answer: may pass.
    Unavailable,
}

/// Looks for one object, or any object under one prefix, in a storage connection of the
/// workspace. `egret-bin` implements it with the Storage router's own rules.
#[async_trait]
pub trait ObjectProbe: Send + Sync {
    /// The rules that need no store: the connection is bound to a warehouse of the workspace
    /// (`LocationUnknown`), the key is a plain key (`KeyInvalid`) and is not under a prefix the
    /// platform owns (`NotPermitted`). Used at validate and release; `exists` runs them again.
    async fn check(&self, req: &ProbeRequest<'_>) -> Result<(), ProbeError>;

    async fn exists(&self, req: &ProbeRequest<'_>) -> Result<ProbeAnswer, ProbeError>;
}

/// `location_unknown`, `location_not_permitted` and `key_invalid` of the `wait.object` steps of
/// `spec`. `may_read` is whether the one who validates holds `storage:read`; the key is checked
/// with each `{{ … }}` replaced by `x`, as the pure check does.
pub async fn location_issues(
    probe: &dyn ObjectProbe,
    workspace: Uuid,
    spec: &egret_dbt_api::DbtPipelineSpec,
    may_read: bool,
) -> Vec<DbtPipelineIssue> {
    let mut out = Vec::new();
    for (i, s) in spec.steps.iter().enumerate() {
        if s.step_type != DbtStepType::WaitObject {
            continue;
        }
        let (Some(location), Some(key)) = (
            s.params.get("location").and_then(Value::as_str),
            s.params.get("key").and_then(Value::as_str),
        ) else {
            continue;
        };
        // A templated name is already refused by the pure check; it is no connection to look up.
        if location.contains("{{") || location.contains("{%") || key.trim().is_empty() {
            continue;
        }
        let key = crate::pipeline_spec::mask_placeholders(key);
        let req = ProbeRequest {
            workspace,
            location,
            key: &key,
            min_size: None,
        };
        let (field, c, why) = match probe.check(&req).await {
            Err(ProbeError::LocationUnknown) => (
                "location",
                code::LOCATION_UNKNOWN,
                "no storage connection of this workspace has this name",
            ),
            Err(ProbeError::KeyInvalid) => (
                "key",
                code::KEY_INVALID,
                "key is a plain object key: no .. or empty segment, no backslash",
            ),
            Err(ProbeError::NotPermitted) => (
                "key",
                code::LOCATION_NOT_PERMITTED,
                "this key is in a prefix the platform keeps for its own data",
            ),
            Err(ProbeError::Unavailable) => continue,
            Ok(()) if !may_read => (
                "location",
                code::LOCATION_NOT_PERMITTED,
                "you may not read this workspace's storage",
            ),
            Ok(()) => continue,
        };
        out.push(step_issue(i, s, &format!("params.{field}"), c, why.into()));
    }
    out
}

pub struct WaitObjectStep {
    pub probe: Arc<dyn ObjectProbe>,
    pub access: Arc<dyn StepAccess>,
}

#[async_trait]
impl StepExecutor for WaitObjectStep {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Wait
    }
    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::WaitObject
    }

    /// Done when the object exists (and is at least `min_size_bytes`), or, for a key ending
    /// in `/`, when at least one object lies under it. Every `error` is a code, never text.
    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let p = |k: &str| ctx.params.get(k).and_then(Value::as_str);
        let (Some(location), Some(key)) = (p("location"), p("key")) else {
            return StepOutput::Failed("the step has no location or key".into());
        };
        let interval = match interval_of(&ctx.params) {
            Ok(i) => i,
            Err(w) => return StepOutput::Failed(w),
        };
        let min_size = ctx.params.get("min_size_bytes").and_then(Value::as_u64);
        // The key was rendered when the run was planned: its rules hold after rendering too.
        if key.is_empty() || !crate::pipeline_spec::plain_object_key(key) {
            return StepOutput::Failed("key_invalid".into());
        }
        let req = ProbeRequest {
            workspace: ctx.workspace,
            location,
            key,
            min_size,
        };
        let req = &req;
        poll(ctx.timeout, interval, |left| async move {
            let limit = left.min(PROBE_LIMIT);
            let one = async {
                // Asked again on each probe: a role taken back ends a long wait.
                if !self.access.may_read_storage(ctx).await {
                    return Err(ProbeError::NotPermitted);
                }
                self.probe.exists(req).await
            };
            match tokio::time::timeout(limit, one).await {
                Err(_) | Ok(Err(ProbeError::Unavailable)) => {
                    Probe::Retry("storage_unavailable".into())
                }
                Ok(Err(ProbeError::LocationUnknown)) => Probe::Fatal("location_unknown".into()),
                Ok(Err(ProbeError::NotPermitted)) => Probe::Fatal("location_not_permitted".into()),
                Ok(Err(ProbeError::KeyInvalid)) => Probe::Fatal("key_invalid".into()),
                Ok(Ok(ProbeAnswer::Found)) => Probe::Done,
                Ok(Ok(ProbeAnswer::NotYet)) => Probe::NotYet,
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

#[cfg(test)]
mod object_tests {
    use super::*;
    use crate::step_exec::StepAccess;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// (location, key, min_size, elapsed) of one probe.
    type Call = (String, String, Option<u64>, Duration);

    /// Answers from a script; the last answer repeats. Records every call.
    struct Script {
        answers: Mutex<VecDeque<Result<ProbeAnswer, ProbeError>>>,
        last: Mutex<Result<ProbeAnswer, ProbeError>>,
        calls: Mutex<Vec<Call>>,
        started: Instant,
        /// How long one probe takes (paused clock).
        takes: Duration,
    }

    impl Script {
        fn new(a: Vec<Result<ProbeAnswer, ProbeError>>) -> Arc<Self> {
            Self::slow(a, Duration::ZERO)
        }
        fn slow(a: Vec<Result<ProbeAnswer, ProbeError>>, takes: Duration) -> Arc<Self> {
            let last = a.last().cloned().unwrap_or(Ok(ProbeAnswer::NotYet));
            Arc::new(Self {
                answers: Mutex::new(a.into()),
                last: Mutex::new(last),
                calls: Mutex::new(Vec::new()),
                started: Instant::now(),
                takes,
            })
        }
        fn n(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
        fn at(&self) -> Vec<u64> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|c| c.3.as_secs())
                .collect()
        }
    }

    #[async_trait]
    impl ObjectProbe for Script {
        async fn check(&self, _: &ProbeRequest<'_>) -> Result<(), ProbeError> {
            Ok(())
        }
        async fn exists(&self, r: &ProbeRequest<'_>) -> Result<ProbeAnswer, ProbeError> {
            self.calls.lock().unwrap().push((
                r.location.to_string(),
                r.key.to_string(),
                r.min_size,
                self.started.elapsed(),
            ));
            if !self.takes.is_zero() {
                tokio::time::sleep(self.takes).await;
            }
            self.answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| *self.last.lock().unwrap())
        }
    }

    struct Reads(bool, Mutex<u32>);
    #[async_trait]
    impl StepAccess for Reads {
        async fn may_use_secrets(&self, _: &StepCtx) -> bool {
            false
        }
        async fn may_read_storage(&self, _: &StepCtx) -> bool {
            *self.1.lock().unwrap() += 1;
            self.0
        }
    }

    fn step(p: &Arc<Script>, may: bool) -> (WaitObjectStep, Arc<Reads>) {
        let access = Arc::new(Reads(may, Mutex::new(0)));
        (
            WaitObjectStep {
                probe: p.clone(),
                access: access.clone(),
            },
            access,
        )
    }

    fn ctx(key: &str, timeout_s: u64) -> StepCtx {
        StepCtx {
            workspace: uuid::Uuid::nil(),
            environment: uuid::Uuid::nil(),
            run: uuid::Uuid::nil(),
            step_id: "w".into(),
            attempt: 1,
            principal: "svc:x".into(),
            release: None,
            params: json!({"location": "raw", "key": key, "interval_s": 30,
                           "timeout_s": timeout_s, "min_size_bytes": 7}),
            timeout: Duration::from_secs(timeout_s),
        }
    }

    use ProbeAnswer::{Found, NotYet};
    use ProbeError::*;

    #[tokio::test(start_paused = true)]
    async fn found_at_once_is_one_poll_and_no_wait() {
        let p = Script::new(vec![Ok(Found)]);
        let out = step(&p, true).0.run(&ctx("a/b.csv", 600)).await;
        assert_eq!(out, StepOutput::Success(json!({"polls": 1, "waited_s": 0})));
        assert_eq!(
            p.calls.lock().unwrap()[0],
            ("raw".into(), "a/b.csv".into(), Some(7), Duration::ZERO)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn found_on_the_third_poll_waited_two_intervals() {
        let p = Script::new(vec![Ok(NotYet), Ok(NotYet), Ok(Found)]);
        let out = step(&p, true).0.run(&ctx("a/b.csv", 600)).await;
        assert_eq!(
            out,
            StepOutput::Success(json!({"polls": 3, "waited_s": 60}))
        );
        assert_eq!(p.at(), vec![0, 30, 60]);
    }

    #[tokio::test(start_paused = true)]
    async fn never_found_times_out_at_the_deadline_with_no_probe_after_it() {
        let p = Script::new(vec![Ok(NotYet)]);
        let t0 = Instant::now();
        let out = step(&p, true).0.run(&ctx("a/b.csv", 100)).await;
        assert_eq!(out, StepOutput::TimedOut);
        assert_eq!(
            t0.elapsed(),
            Duration::from_secs(100),
            "not before, not after"
        );
        // 0, 30, 60, 90; the sleep after the last is cut to 10 s and nothing runs at 100.
        assert_eq!(p.at(), vec![0, 30, 60, 90]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_still_runs_when_one_second_is_left() {
        let p = Script::new(vec![Ok(NotYet)]);
        let t0 = Instant::now();
        let out = step(&p, true).0.run(&ctx("a/b.csv", 91)).await;
        assert_eq!(out, StepOutput::TimedOut);
        assert_eq!(t0.elapsed(), Duration::from_secs(91));
        // The probe at 90 s has 1 s left and still runs; only a spent budget stops the loop.
        assert_eq!(p.at(), vec![0, 30, 60, 90]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_in_flight_at_the_deadline_is_dropped() {
        let p = Script::slow(vec![Ok(NotYet)], Duration::from_secs(3600));
        let t0 = Instant::now();
        let out = step(&p, true).0.run(&ctx("a/b.csv", 40)).await;
        // The probe may take only what is left (40 s): one Unavailable try, then the wait ends
        // at the deadline with a timeout, not a failure.
        assert_eq!(out, StepOutput::TimedOut);
        assert_eq!(t0.elapsed(), Duration::from_secs(40));
        assert_eq!(p.n(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_longer_than_sixty_seconds_counts_as_one_unavailable_try() {
        let p = Script::slow(vec![Ok(NotYet)], Duration::from_secs(3600));
        let out = step(&p, true).0.run(&ctx("a/b.csv", 100_000)).await;
        assert_eq!(out, StepOutput::Failed("storage_unavailable".into()));
        assert_eq!(p.n(), 3);
        // 60 s of probe, then a 30 s sleep, twice, then the third probe: 0, 90, 180.
        assert_eq!(p.at(), vec![0, 90, 180]);
    }

    #[tokio::test(start_paused = true)]
    async fn three_unavailable_in_a_row_end_the_step_and_two_then_found_do_not() {
        let p = Script::new(vec![Err(Unavailable)]);
        let out = step(&p, true).0.run(&ctx("a/b.csv", 6000)).await;
        assert_eq!(out, StepOutput::Failed("storage_unavailable".into()));
        assert_eq!(p.n(), 3);
        let p = Script::new(vec![Err(Unavailable), Err(Unavailable), Ok(Found)]);
        let out = step(&p, true).0.run(&ctx("a/b.csv", 6000)).await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
        // A good answer, and NotYet, reset the count.
        let p = Script::new(vec![
            Err(Unavailable),
            Err(Unavailable),
            Ok(NotYet),
            Err(Unavailable),
            Err(Unavailable),
            Ok(Found),
        ]);
        let out = step(&p, true).0.run(&ctx("a/b.csv", 6000)).await;
        assert!(matches!(out, StepOutput::Success(_)), "{out:?}");
        assert_eq!(p.n(), 6);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_ends_the_step_at_once_with_its_code_and_no_retry() {
        for (e, code) in [
            (LocationUnknown, "location_unknown"),
            (NotPermitted, "location_not_permitted"),
            (KeyInvalid, "key_invalid"),
        ] {
            let p = Script::new(vec![Err(e), Ok(Found)]);
            let out = step(&p, true).0.run(&ctx("a/b.csv", 6000)).await;
            assert_eq!(out, StepOutput::Failed(code.into()));
            assert_eq!(p.n(), 1, "{code} is not retried");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_principal_without_storage_read_never_reaches_the_probe() {
        let p = Script::new(vec![Ok(Found)]);
        let out = step(&p, false).0.run(&ctx("a/b.csv", 600)).await;
        assert_eq!(out, StepOutput::Failed("location_not_permitted".into()));
        assert_eq!(p.n(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_permission_is_asked_again_on_every_probe() {
        let p = Script::new(vec![Ok(NotYet), Ok(NotYet), Ok(Found)]);
        let (s, access) = step(&p, true);
        s.run(&ctx("a/b.csv", 600)).await;
        assert_eq!(*access.1.lock().unwrap(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rendered_key_that_breaks_the_rules_is_refused_before_any_store_call() {
        for key in [
            "../x",
            "a/../x",
            "a/%2e%2e/x",
            "a/%252e%252e/x",
            "a//b",
            "a\\b",
            "/a",
            "a/./b",
            "a/\u{7}b",
        ] {
            let p = Script::new(vec![Ok(Found)]);
            let out = step(&p, true).0.run(&ctx(key, 600)).await;
            assert_eq!(out, StepOutput::Failed("key_invalid".into()), "{key:?}");
            assert_eq!(p.n(), 0, "{key:?}");
        }
        // A prefix key and a plain one pass.
        for key in ["a/b/", "a/b.csv", "2026-03-29/_SUCCESS"] {
            let p = Script::new(vec![Ok(Found)]);
            let out = step(&p, true).0.run(&ctx(key, 600)).await;
            assert!(matches!(out, StepOutput::Success(_)), "{key}: {out:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_before_inside_and_during_a_sleep_leaves_no_call_after_the_drop() {
        // Before the first probe: the future is dropped without being polled.
        let p = Script::new(vec![Ok(NotYet)]);
        let (s, _) = step(&p, true);
        drop(s.run(&ctx("a/b.csv", 600)));
        assert_eq!(p.n(), 0);
        // Inside a probe.
        let p = Script::slow(vec![Ok(NotYet)], Duration::from_secs(50));
        let (s, _) = step(&p, true);
        let c = ctx("a/b.csv", 6000);
        let r = tokio::time::timeout(Duration::from_secs(10), s.run(&c)).await;
        assert!(r.is_err());
        tokio::time::sleep(Duration::from_secs(5000)).await;
        assert_eq!(p.n(), 1);
        // During a sleep.
        let p = Script::new(vec![Ok(NotYet)]);
        let (s, _) = step(&p, true);
        let c = ctx("a/b.csv", 6000);
        let r = tokio::time::timeout(Duration::from_secs(40), s.run(&c)).await;
        assert!(r.is_err());
        tokio::time::sleep(Duration::from_secs(5000)).await;
        assert_eq!(p.n(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_step_error_and_debug_output_carry_only_a_code() {
        let p = Script::new(vec![Err(Unavailable)]);
        let out = step(&p, true)
            .0
            .run(&ctx("secret-bucket/a.csv", 6000))
            .await;
        let text = format!("{out:?} {:?}", ProbeError::Unavailable);
        for leak in ["secret-bucket", "a.csv", "http", "raw"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_without_location_or_key_fails_without_a_probe() {
        let p = Script::new(vec![Ok(Found)]);
        let mut c = ctx("a/b.csv", 600);
        c.params = json!({"interval_s": 30});
        assert!(matches!(
            step(&p, true).0.run(&c).await,
            StepOutput::Failed(_)
        ));
        assert_eq!(p.n(), 0);
    }

    /// Answers `check` as told; records the keys it was asked about.
    struct Check(Result<(), ProbeError>, Mutex<Vec<String>>);
    #[async_trait]
    impl ObjectProbe for Check {
        async fn check(&self, r: &ProbeRequest<'_>) -> Result<(), ProbeError> {
            self.1.lock().unwrap().push(r.key.to_string());
            self.0
        }
        async fn exists(&self, _: &ProbeRequest<'_>) -> Result<ProbeAnswer, ProbeError> {
            panic!("validate never probes")
        }
    }

    fn spec_of(location: &str, key: &str) -> egret_dbt_api::DbtPipelineSpec {
        let y = format!(
            "name: p\nsteps:\n  - id: w\n    type: wait.object\n    params:\n      \
             location: \"{location}\"\n      key: \"{key}\"\n      interval_s: 30\n      timeout_s: 600\n"
        );
        crate::pipeline_spec::parse_yaml(&y).ok().unwrap().spec
    }

    async fn issues(c: Result<(), ProbeError>, may: bool, loc: &str, key: &str) -> Vec<String> {
        let p = Check(c, Mutex::new(vec![]));
        location_issues(&p, Uuid::nil(), &spec_of(loc, key), may)
            .await
            .into_iter()
            .map(|i| format!("{}@{}", i.code, i.path))
            .collect()
    }

    #[tokio::test]
    async fn location_issues_name_each_refusal_at_its_field() {
        let at = |c| issues(c, true, "lake", "in/x");
        assert_eq!(
            at(Err(ProbeError::LocationUnknown)).await,
            ["location_unknown@steps[0].params.location"]
        );
        assert_eq!(
            at(Err(ProbeError::KeyInvalid)).await,
            ["key_invalid@steps[0].params.key"]
        );
        assert_eq!(
            at(Err(ProbeError::NotPermitted)).await,
            ["location_not_permitted@steps[0].params.key"]
        );
        // The store being down is no finding about the pipeline.
        assert!(at(Err(ProbeError::Unavailable)).await.is_empty());
        assert!(at(Ok(())).await.is_empty());
        // No `storage:read`: refused at the location, and only when the rest is fine.
        assert_eq!(
            issues(Ok(()), false, "lake", "in/x").await,
            ["location_not_permitted@steps[0].params.location"]
        );
        assert_eq!(
            issues(Err(ProbeError::LocationUnknown), false, "lake", "in/x").await,
            ["location_unknown@steps[0].params.location"]
        );
    }

    #[tokio::test]
    async fn location_issues_mask_placeholders_and_skip_a_templated_location() {
        let p = Check(Ok(()), Mutex::new(vec![]));
        let spec = spec_of("lake", "in/{{ ds }}/_SUCCESS");
        location_issues(&p, Uuid::nil(), &spec, true).await;
        assert_eq!(*p.1.lock().unwrap(), ["in/x/_SUCCESS"]);
        let p = Check(Err(ProbeError::LocationUnknown), Mutex::new(vec![]));
        let spec = spec_of("{{ where }}", "in/x");
        assert!(location_issues(&p, Uuid::nil(), &spec, true)
            .await
            .is_empty());
        assert!(
            p.1.lock().unwrap().is_empty(),
            "a templated name is not looked up"
        );
    }
}
